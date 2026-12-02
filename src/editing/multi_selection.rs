use regex::RegexBuilder;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    buffer::Buffer,
    undo::{TextPosition, TextRange},
};

/// Half-open range in document-wide Unicode scalar coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CharRange {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl CharRange {
    pub(crate) const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub(crate) fn text_range(self, buffer: &Buffer) -> TextRange {
        TextRange::new(
            buffer.char_idx_to_position(self.start),
            buffer.char_idx_to_position(self.end),
        )
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// Ordered occurrences and selected ranges for one Ctrl-N session.
#[derive(Debug, Clone)]
pub(crate) struct SelectionSet {
    candidates: Vec<CharRange>,
    // Sorted candidate indices preserve identity even when two cursors coincide.
    selected: Vec<usize>,
    active_candidate: usize,
    direction: TraversalDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TraversalDirection {
    Forward,
    Backward,
}

impl SelectionSet {
    /// Creates a selection set from explicit ranges and activates `active`.
    pub(crate) fn from_ranges(mut ranges: Vec<CharRange>, active: usize) -> Option<Self> {
        if ranges.is_empty() {
            return None;
        }
        let active = active.min(ranges.len() - 1);
        let start = ranges[active].start;
        // Stable sorting retains the relative position of equal starts.
        let tie = ranges[..active].iter().filter(|r| r.start == start).count();
        ranges.sort_by_key(|range| range.start);
        let active_candidate = ranges.partition_point(|r| r.start < start) + tie;
        Some(Self {
            selected: (0..ranges.len()).collect(),
            candidates: ranges,
            active_candidate,
            direction: TraversalDirection::Forward,
        })
    }

    /// Selects the exact keyword run or single punctuation/whitespace grapheme under `cursor`.
    pub(crate) fn from_cursor(
        buffer: &Buffer,
        cursor: TextPosition,
        ignorecase: bool,
        smartcase: bool,
    ) -> Option<Self> {
        let range = Self::range_at_cursor(buffer, cursor)?;
        Self::from_seed_range(buffer, range, ignorecase, smartcase, true)
    }

    /// Creates a selection set from an explicit literal range.
    pub(crate) fn from_literal_range(
        buffer: &Buffer,
        range: CharRange,
        ignorecase: bool,
        smartcase: bool,
    ) -> Option<Self> {
        Self::from_seed_range(buffer, range, ignorecase, smartcase, false)
    }

    fn from_seed_range(
        buffer: &Buffer,
        range: CharRange,
        ignorecase: bool,
        smartcase: bool,
        whole_keyword: bool,
    ) -> Option<Self> {
        let contents = buffer.contents();
        let rope = buffer.contents_snapshot();
        if range.start >= range.end || range.end > rope.len_chars() {
            return None;
        }
        let (start, end) = (range.start, range.end);
        let needle = &contents[rope.char_to_byte(start)..rope.char_to_byte(end)];
        let case_insensitive = ignorecase && !(smartcase && needle.chars().any(char::is_uppercase));
        let regex = RegexBuilder::new(&regex::escape(needle))
            .case_insensitive(case_insensitive)
            .build()
            .ok()?;
        let keyword = whole_keyword && needle.graphemes(true).all(keyword_grapheme);

        // Match starts and ends each advance monotonically for a literal.
        // A rejected partial grapheme may overlap a valid later match.
        let mut starts = boundaries(&contents, keyword);
        let mut ends = boundaries(&contents, keyword);
        let mut candidates = Vec::new();
        let mut offset = 0;
        while let Some(found) = regex.find_at(&contents, offset) {
            let start = starts(found.start());
            if start.byte != found.start() {
                offset = start.byte;
                continue;
            }
            if start.previous_keyword {
                offset = found.end();
                continue;
            }
            let end = ends(found.end());
            if end.next_keyword && end.byte == found.end() {
                offset = found.end();
                continue;
            }
            if end.byte != found.end() {
                offset = start.next;
                continue;
            }
            candidates.push(CharRange::new(start.scalar, end.scalar));
            offset = found.end();
        }
        if !candidates.contains(&range) {
            candidates.retain(|candidate| candidate.end <= start || candidate.start >= end);
            candidates.push(range);
            candidates.sort_by_key(|candidate| candidate.start);
        }
        let active_candidate = candidates
            .iter()
            .position(|candidate| *candidate == range)?;

        Some(Self {
            candidates,
            selected: vec![active_candidate],
            active_candidate,
            direction: TraversalDirection::Forward,
        })
    }

    /// Returns the keyword run or single punctuation/whitespace grapheme under `cursor`.
    pub(crate) fn range_at_cursor(buffer: &Buffer, cursor: TextPosition) -> Option<CharRange> {
        let index = buffer.position_to_char_idx(cursor);
        let position = buffer.char_idx_to_position(index);
        let line = buffer.get(position.line)?;
        let mut scalar = index - position.character;
        let mut clusters = line.graphemes(true).peekable();
        while let Some(g) = clusters.next() {
            let start = scalar;
            scalar += g.chars().count();
            if keyword_grapheme(g) {
                while let Some(next) = clusters.next_if(|next| keyword_grapheme(next)) {
                    scalar += next.chars().count();
                }
            }
            if index < scalar {
                return (!g.starts_with(is_line_ending)).then_some(CharRange::new(start, scalar));
            }
        }
        None
    }

    /// Adds the next occurrence, wrapping at the end of the document.
    pub(crate) fn select_next(&mut self) {
        self.select_in_direction(TraversalDirection::Forward);
    }

    /// Adds the previous occurrence, wrapping at the start of the document.
    pub(crate) fn select_previous(&mut self) {
        self.select_in_direction(TraversalDirection::Backward);
    }

    /// Drops the active occurrence and selects the next one in the current direction.
    pub(crate) fn skip_active(&mut self) {
        self.selected.remove(self.active_index());
        self.select_in_direction(self.direction);
    }

    /// Removes the active selection and activates its previous selected neighbor.
    pub(crate) fn remove_active(&mut self) -> bool {
        let index = self.active_index();
        self.selected.remove(index);
        if self.selected.is_empty() {
            return false;
        }
        self.active_candidate = self.selected[index.saturating_sub(1)];
        true
    }

    fn select_in_direction(&mut self, direction: TraversalDirection) {
        self.direction = direction;
        self.advance_candidate(direction);
        if let Err(index) = self.selected.binary_search(&self.active_candidate) {
            self.selected.insert(index, self.active_candidate);
        }
    }

    fn advance_candidate(&mut self, direction: TraversalDirection) {
        self.active_candidate = match direction {
            TraversalDirection::Forward => (self.active_candidate + 1) % self.candidates.len(),
            TraversalDirection::Backward => self
                .active_candidate
                .checked_sub(1)
                .unwrap_or(self.candidates.len() - 1),
        };
    }

    pub(crate) fn ranges(&self) -> impl ExactSizeIterator<Item = &CharRange> {
        self.selected.iter().map(|&id| &self.candidates[id])
    }

    pub(crate) fn selected_ranges(&self) -> Vec<CharRange> {
        self.ranges().copied().collect()
    }

    pub(crate) fn active_range(&self) -> CharRange {
        self.candidates[self.active_candidate]
    }

    pub(crate) fn active_index(&self) -> usize {
        self.selected
            .binary_search(&self.active_candidate)
            .expect("active occurrence is selected")
    }

    pub(crate) fn active_selection(&self) -> (usize, usize) {
        (self.active_index() + 1, self.selected.len())
    }

    pub(crate) fn replace_ranges(&mut self, ranges: Vec<CharRange>, active: usize) {
        self.selected.clear();
        self.selected.extend(0..ranges.len());
        self.active_candidate = active.min(ranges.len().saturating_sub(1));
        self.candidates = ranges;
    }

    /// Adds a range in document order or activates an existing selection.
    pub(crate) fn add_or_activate(&mut self, range: CharRange) {
        if let Some(&id) = self.selected.iter().find(|&&i| self.candidates[i] == range) {
            self.active_candidate = id;
            return;
        }
        let mut ranges = self.selected_ranges();
        ranges.push(range);
        let direction = self.direction;
        *self = Self::from_ranges(ranges, self.selected.len()).expect("nonempty");
        self.direction = direction;
    }

    pub(crate) fn text_ranges(&self, buffer: &Buffer) -> Vec<TextRange> {
        self.ranges().map(|r| r.text_range(buffer)).collect()
    }
}

struct Boundary {
    byte: usize,
    next: usize,
    scalar: usize,
    previous_keyword: bool,
    next_keyword: bool,
}

fn boundaries(text: &str, keyword: bool) -> impl FnMut(usize) -> Boundary + '_ {
    let mut clusters = text.grapheme_indices(true).peekable();
    let mut scalar = 0;
    let mut previous_keyword = false;
    move |position| {
        while let Some((_, cluster)) = clusters.next_if(|(i, _)| *i < position) {
            scalar += cluster.chars().count();
            previous_keyword = keyword && keyword_grapheme(cluster);
        }
        let (byte, cluster) = clusters.peek().copied().unwrap_or((text.len(), ""));
        Boundary {
            byte,
            next: byte + cluster.len(),
            scalar,
            previous_keyword,
            next_keyword: keyword && keyword_grapheme(cluster),
        }
    }
}

fn keyword_grapheme(text: &str) -> bool {
    text.starts_with(crate::unicode_utils::is_keyword_char)
}

fn is_line_ending(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_at(contents: &str, character: usize, case_insensitive: bool) -> SelectionSet {
        let buffer = Buffer::new(None, contents.to_string());
        SelectionSet::from_cursor(
            &buffer,
            TextPosition::new(0, character),
            case_insensitive,
            false,
        )
        .unwrap()
    }

    #[test]
    fn keyword_matches_are_whole_words_and_wrap() {
        let mut set = set_at("foo foo_bar foo", 1, false);
        assert_eq!(set.selected_ranges().as_slice(), &[CharRange::new(0, 3)]);

        set.select_next();
        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(0, 3), CharRange::new(12, 15)]
        );
        assert_eq!(set.active_range(), CharRange::new(12, 15));

        set.select_next();
        assert_eq!(set.active_range(), CharRange::new(0, 3));
    }

    #[test]
    fn next_and_previous_activate_existing_or_add_wrapped_matches() {
        let mut set = set_at("foo foo foo foo", 1, false);
        set.select_next();
        assert_eq!(set.active_selection(), (2, 2));

        set.select_previous();
        assert_eq!(set.active_selection(), (1, 2));

        set.select_previous();
        assert_eq!(set.active_range(), CharRange::new(12, 15));
        assert_eq!(set.active_selection(), (3, 3));
    }

    #[test]
    fn skip_follows_direction_and_remove_chooses_selected_neighbor() {
        let mut set = set_at("foo foo foo foo", 1, false);
        set.select_next();
        set.select_previous();
        set.skip_active();
        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(4, 7), CharRange::new(12, 15)]
        );
        assert_eq!(set.active_range(), CharRange::new(12, 15));

        assert!(set.remove_active());
        assert_eq!(set.selected_ranges().as_slice(), &[CharRange::new(4, 7)]);
        assert_eq!(set.active_selection(), (1, 1));
        assert!(!set.remove_active());
    }

    #[test]
    fn skipping_after_selecting_every_match_reduces_the_set() {
        let mut set = set_at("foo foo", 1, false);
        set.select_next();
        set.skip_active();
        assert_eq!(set.selected_ranges().as_slice(), &[CharRange::new(0, 3)]);
        assert_eq!(set.active_selection(), (1, 1));
    }

    #[test]
    fn removing_the_first_selection_activates_the_next_remaining_one() {
        let mut set = set_at("foo foo", 1, false);
        set.select_next();
        set.select_previous();

        assert!(set.remove_active());
        assert_eq!(set.selected_ranges().as_slice(), &[CharRange::new(4, 7)]);
        assert_eq!(set.active_range(), CharRange::new(4, 7));
    }

    #[test]
    fn collapsed_duplicate_cursors_keep_the_active_selection_index() {
        let mut set = set_at("..", 0, false);
        set.select_next();
        set.replace_ranges(vec![CharRange::new(0, 0), CharRange::new(0, 0)], 1);

        assert_eq!(set.active_selection(), (2, 2));
    }

    #[test]
    fn seeded_occurrences_use_whole_graphemes_and_keyword_boundaries() {
        let mut word = set_at("e\u{301}x e\u{301}x e\u{301}xy", 1, false);
        word.select_next();
        word.select_next();
        assert_eq!(
            word.selected_ranges(),
            [CharRange::new(0, 3), CharRange::new(4, 7)]
        );
        let mut emoji = set_at("👩‍💻 👩 👩‍💻", 0, false);
        emoji.select_next();
        assert_eq!(
            emoji.selected_ranges(),
            [CharRange::new(0, 3), CharRange::new(6, 9)]
        );
        let mut flags = set_at("🇰🇺🇺🇺 🇰🇺🇺🇺", 2, false);
        flags.select_next();
        assert_eq!(
            flags.selected_ranges(),
            [CharRange::new(2, 4), CharRange::new(7, 9)]
        );
        let mut single = set_at("👩‍💻 👩", 4, false);
        single.select_next();
        assert_eq!(single.selected_ranges(), [CharRange::new(4, 5)]);
    }

    #[test]
    fn punctuation_and_whitespace_select_one_grapheme() {
        let punctuation = set_at("foo.bar", 3, false);
        assert_eq!(
            punctuation.selected_ranges().as_slice(),
            &[CharRange::new(3, 4)]
        );

        let whitespace = set_at("foo bar", 3, false);
        assert_eq!(
            whitespace.selected_ranges().as_slice(),
            &[CharRange::new(3, 4)]
        );
    }

    #[test]
    fn case_insensitive_matching_preserves_ranges() {
        let mut set = set_at("foo Foo FOO", 1, true);
        set.select_next();
        set.select_next();
        assert_eq!(
            set.selected_ranges().as_slice(),
            &[
                CharRange::new(0, 3),
                CharRange::new(4, 7),
                CharRange::new(8, 11)
            ]
        );
    }

    #[test]
    fn smartcase_keeps_uppercase_needles_case_sensitive() {
        let buffer = Buffer::new(None, "Foo foo Foo".to_string());
        let mut set =
            SelectionSet::from_cursor(&buffer, TextPosition::new(0, 1), true, true).unwrap();
        set.select_next();
        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(0, 3), CharRange::new(8, 11)]
        );
    }

    #[test]
    fn unicode_ranges_use_scalar_offsets() {
        let mut set = set_at("café café", 2, false);
        set.select_next();
        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(0, 4), CharRange::new(5, 9)]
        );
    }

    #[test]
    fn explicit_ranges_match_literal_text_instead_of_expanding_to_words() {
        let buffer = Buffer::new(None, "foobar foo".to_string());
        let mut set =
            SelectionSet::from_literal_range(&buffer, CharRange::new(0, 3), false, false).unwrap();

        set.select_next();

        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(0, 3), CharRange::new(7, 10)]
        );
        assert_eq!(set.active_range(), CharRange::new(7, 10));
    }

    #[test]
    fn explicit_ranges_remain_the_seed_when_an_earlier_match_overlaps_them() {
        let buffer = Buffer::new(None, "aaa".to_string());
        let mut set =
            SelectionSet::from_literal_range(&buffer, CharRange::new(1, 3), false, false).unwrap();

        set.select_next();

        assert_eq!(set.selected_ranges().as_slice(), &[CharRange::new(1, 3)]);
        assert_eq!(set.active_range(), CharRange::new(1, 3));
    }

    #[test]
    fn explicit_ranges_skip_matches_that_end_inside_a_grapheme() {
        let buffer = Buffer::new(None, "a a\u{301} a".to_string());
        let mut set =
            SelectionSet::from_literal_range(&buffer, CharRange::new(0, 1), false, false).unwrap();

        set.select_next();

        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(0, 1), CharRange::new(5, 6)]
        );
        assert_eq!(set.active_range(), CharRange::new(5, 6));
    }

    #[test]
    fn explicit_ranges_skip_matches_that_start_inside_a_grapheme() {
        let buffer = Buffer::new(None, "👩 👨‍👩‍👧 👩".to_string());
        let mut set =
            SelectionSet::from_literal_range(&buffer, CharRange::new(0, 1), false, false).unwrap();

        set.select_next();

        assert_eq!(
            set.selected_ranges().as_slice(),
            &[CharRange::new(0, 1), CharRange::new(8, 9)]
        );
        assert_eq!(set.active_range(), CharRange::new(8, 9));
    }
}
