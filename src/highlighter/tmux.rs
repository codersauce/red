//! Port of Neovim v0.12.6 runtime/syntax/tmux.vim by Eric Pruitt.
//! The keyword tables and rule ordering follow that snapshot. See licenses/neovim.txt.
use std::{collections::HashMap, ops::Range, sync::LazyLock};

use regex::Regex;

use super::{push_style, Style, StyleInfo, Theme};
use crate::color::Color;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Group {
    Commands,
    Options,
    Enums,
    Key,
    Number,
    Flags,
    Control,
    Variable,
    VariableExpansion,
    InvalidVariableExpansion,
    Escape,
    FormatString,
    String,
    UninterpolatedString,
    Comment,
    Todo,
    Colour(u8),
}

use Group::*;

static WORDS: LazyLock<HashMap<&str, Group>> = LazyLock::new(|| {
    let mut words = HashMap::new();
    let mut group = Options;
    for word in include_str!("tmux-keywords.txt").split_whitespace() {
        match word {
            "#Options" => group = Options,
            "#Commands" => group = Commands,
            "#Enums" => group = Enums,
            _ => {
                words.insert(word, group);
            }
        }
    }
    words
});

pub(super) struct Styles(HashMap<Group, Style>);

impl Styles {
    pub(super) fn new(theme: &Theme) -> Self {
        let mut styles = HashMap::new();
        for (groups, scopes) in [
            (&[Commands][..], &["keyword"][..]),
            (&[Options], &["function", "entity.name.function"]),
            (&[Enums], &["constant.builtin.boolean", "constant.language"]),
            (
                &[Key, Escape],
                &["escape", "constant.character.escape", "string.special"],
            ),
            (&[Number], &["constant.numeric", "constant.builtin"]),
            (
                &[Flags, Variable, VariableExpansion, FormatString],
                &["variable.parameter"],
            ),
            (&[Control], &["keyword.control", "keyword"]),
            (&[InvalidVariableExpansion], &["invalid.illegal", "error"]),
            (&[String, UninterpolatedString], &["string"]),
            (&[Comment], &["comment"]),
            (&[Todo], &["keyword.other.todo", "keyword"]),
        ] {
            if let Some(style) = scopes.iter().find_map(|scope| theme.get_style(scope)) {
                for group in groups {
                    styles.insert(*group, style.clone());
                }
            }
        }
        Self(styles)
    }

    pub(super) fn highlight(&self, text: &str) -> Vec<StyleInfo> {
        let mut spans = Vec::new();
        scan(text, |range, group| match group {
            Colour(n) => push_style(Some(&palette(n)), range, &mut spans),
            _ => push_style(self.0.get(&group), range, &mut spans),
        });
        spans
    }
}

// Red styles store RGB. Use the xterm palette and Vim's light backdrop for near-black.
fn palette(n: u8) -> Style {
    let (r, g, b) = match n {
        0..=15 => {
            const ANSI: [u32; 16] = [
                0, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
                0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
            ];
            let rgb = ANSI[n as usize];
            ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        }
        16..=231 => {
            let cube = |v: u8| [0, 95, 135, 175, 215, 255][usize::from(v % 6)];
            let i = n - 16;
            (cube(i / 36), cube(i / 6), cube(i))
        }
        _ => {
            let gray = 8 + (n - 232) * 10;
            (gray, gray, gray)
        }
    };
    Style {
        fg: Some(Color::Rgb { r, g, b }),
        bg: matches!(n, 0 | 16 | 232..=234).then_some(Color::Rgb {
            r: 255,
            g: 255,
            b: 255,
        }),
        ..Style::default()
    }
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_')
}

fn word_group(word: &str) -> Option<Group> {
    if let Some(group) = WORDS.get(word) {
        return Some(*group);
    }
    if word.bytes().all(|c| c.is_ascii_digit()) {
        return Some(Number);
    }
    let n = word
        .strip_prefix("colour")
        .or_else(|| word.strip_prefix("color"))?;
    if n.starts_with('0') && n.len() > 1 {
        return None;
    }
    n.parse().ok().map(Colour)
}

static ASSIGN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t]*[a-zA-Z_][a-zA-Z_0-9]*=").unwrap());
static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ \t]?%(if|elif|else|endif|hidden)([ \t]|$)").unwrap());
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\\(u[[:xdigit:]]{4}|U[[:xdigit:]]{8}|[0-7]{3}|[\\ernt$])").unwrap()
});
static VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\$(\{[a-zA-Z_][a-zA-Z_0-9]*\}|[a-zA-Z_][a-zA-Z_0-9]*)").unwrap()
});

#[derive(Default)]
struct State {
    region: Option<Group>,
    assignment: bool,
    // A format can nest inside quotes and continue across physical lines.
    format: Option<(char, usize)>,
    continued: bool,
}

impl State {
    /// Consume at least one UTF-8 character. Contained matches take precedence
    /// over their enclosing region, so emitted runs never overlap.
    fn next(&mut self, s: &str, first: bool) -> (usize, Option<Group>) {
        let c = s.chars().next().unwrap();
        let next = s.as_bytes().get(1).copied();
        if let Some((close, depth)) = &mut self.format {
            if (*close == '}' && s.starts_with("#{")) || (*close == ')' && s.starts_with("#(")) {
                // Vim skips through the first nested closer (non-greedy).
                *depth = 2;
                return (2, Some(FormatString));
            }
            if c == *close {
                *depth -= 1;
                if *depth == 0 {
                    self.format = None;
                }
            }
            return (c.len_utf8(), Some(FormatString));
        }
        if self.region == Some(Comment) {
            if word_char(c) {
                let len = s.find(|c| !word_char(c)).unwrap_or(s.len());
                let todo = matches!(&s[..len], "FIXME" | "NOTE" | "TODO" | "XXX");
                return (len, Some(if todo { Todo } else { Comment }));
            }
            return (c.len_utf8(), Some(Comment));
        }
        let quoted = self.region.is_some();
        if c == '#' && (quoted || !self.assignment) {
            if next == Some(b'{') || quoted && next == Some(b'(') {
                self.format = Some((if next == Some(b'{') { '}' } else { ')' }, 1));
                return (2, Some(FormatString));
            }
            if quoted && next.is_some_and(|b| b"#DFhHIPSTW".contains(&b)) {
                return (2, Some(FormatString));
            }
            if !quoted {
                self.region = Some(Comment);
                return (1, self.region);
            }
        }
        if c == '\\' && next.is_none() {
            self.continued = true;
        }
        if self.region != Some(UninterpolatedString) {
            if c == '\\' {
                if let Some(m) = ESCAPE.find(s) {
                    return (m.end(), Some(Escape));
                }
                if quoted && next == Some(b'"')
                    || self.assignment && matches!(next, Some(b' ' | b'\t'))
                {
                    return (2, self.region);
                }
            }
            if c == '$' {
                if let Some(m) = VARIABLE.find(s) {
                    return (m.end(), Some(VariableExpansion));
                }
                if next == Some(b'{') {
                    let end = s.find('}').map_or(s.len(), |i| i + 1);
                    self.continued = quoted && end == s.len();
                    return (end, Some(InvalidVariableExpansion));
                }
                if let Some(ch) = s[1..].chars().next().filter(|ch| !matches!(ch, ' ' | '\t')) {
                    return (1 + ch.len_utf8(), Some(InvalidVariableExpansion));
                }
            }
        }
        if let Some(region) = self.region {
            if matches!((region, c), (String, '"') | (UninterpolatedString, '\'')) {
                self.region = None;
            }
            return (c.len_utf8(), Some(region));
        }
        if matches!(c, '"' | '\'') {
            self.region = Some(if c == '"' {
                String
            } else {
                UninterpolatedString
            });
            return (1, self.region);
        }
        self.unquoted(s, first)
    }

    fn unquoted(&mut self, s: &str, first: bool) -> (usize, Option<Group>) {
        let c = s.chars().next().unwrap();
        let next = s.as_bytes().get(1).copied();
        if first && !self.assignment {
            if let Some(m) = ASSIGN.find(s) {
                // Vim keywords win over regions beginning in the same column.
                if let Some(group) = WORDS.get(&s[..m.end() - 1]) {
                    return (m.end() - 1, Some(*group));
                }
                self.assignment = true;
                return (m.end() - 1, Some(Variable));
            }
        }
        let space = matches!(c, ' ' | '\t');
        if (space && next == Some(b'%')) || (first && c == '%') {
            if let Some(m) = CONTROL.find(s) {
                return (m.end(), Some(Control));
            }
        }
        if self.assignment {
            self.assignment = !space;
            return (c.len_utf8(), space.then_some(Variable));
        }
        if space && next == Some(b'-') {
            let letters = s[2..].bytes().take_while(u8::is_ascii_alphabetic).count();
            if letters > 0 {
                return (2 + letters, Some(Flags));
            }
        }
        if c == '^' || s.starts_with("C-") || s.starts_with("M-") {
            let len = s.find(char::is_whitespace).unwrap_or(s.len());
            let prefix_len = if c == '^' { 1 } else { 2 };
            if len > prefix_len {
                return (len, Some(Key));
            }
        }
        if word_char(c) {
            let len = s.find(|c| !word_char(c)).unwrap_or(s.len());
            let word = &s[..len];
            let group = word_group(word);
            // The key pattern is unanchored, even inside an unknown word.
            if group.is_none() {
                if let Some(i) = word
                    .as_bytes()
                    .windows(2)
                    .position(|pair| matches!(pair, b"C-" | b"M-"))
                {
                    if i > 0 {
                        return (i, None);
                    }
                }
            }
            return (len, group);
        }
        (c.len_utf8(), None)
    }
}

fn scan(text: &str, mut emit: impl FnMut(Range<usize>, Group)) {
    let mut state = State::default();
    let mut offset = 0;
    for row in text.split_inclusive('\n') {
        let line = row.trim_end_matches(['\r', '\n']);
        let (mut at, mut start, mut previous) = (0, 0, None);
        state.continued = false;
        while at < line.len() {
            let (len, group) = state.next(&line[at..], at == 0);
            if group != previous {
                if let Some(prev) = previous {
                    emit(offset + start..offset + at, prev);
                }
                start = at;
                previous = group;
            }
            at += len;
        }
        if let Some(prev) = previous {
            emit(offset + start..offset + at, prev);
        }
        let continued_comment =
            state.region == Some(Comment) && line.ends_with('\\') && !line.ends_with("\\\\");
        if !state.continued && !continued_comment && state.format.is_none() {
            state = State::default();
        }
        offset += row.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn palette_and_theme_styles() {
        let theme = crate::theme::parse_vscode_theme("themes/red-light.json").unwrap();
        let styles = Styles::new(&theme);
        let spans = styles.highlight("set-option -g default-shell C-s colour16 color196 colour255");
        assert_eq!(spans.len(), 7);
        for (span, scope) in
            spans
                .iter()
                .zip(["keyword", "variable.parameter", "function", "escape"])
        {
            assert_eq!(span.style, theme.get_style(scope).unwrap());
        }
        assert_eq!(
            spans[4].style.bg,
            Some(Color::Rgb {
                r: 255,
                g: 255,
                b: 255
            })
        );
        assert_eq!(spans[5].style.fg, Some(Color::Rgb { r: 255, g: 0, b: 0 }));
        assert_eq!(
            spans[6].style.fg,
            Some(Color::Rgb {
                r: 238,
                g: 238,
                b: 238
            })
        );
    }

    #[test]
    fn matches_neovim_byte_ranges() {
        let fixture = include_str!("../../tests/fixtures/tmux/tmux.conf");
        for text in [fixture.to_owned(), fixture.replace('\n', "\r\n")] {
            let mut actual = std::string::String::new();
            scan(&text, |range, group| {
                let prefix = &text[..range.start];
                let row = prefix.matches('\n').count() + 1;
                let start = prefix.rsplit('\n').next().unwrap().len();
                let name = match group {
                    Colour(n) => format!("Colour{n}"),
                    _ => format!("{group:?}"),
                };
                writeln!(actual, "{row} {start} {} {name}", start + range.len()).unwrap();
            });
            assert_eq!(
                actual,
                include_str!("../../tests/fixtures/tmux/expected.txt")
            );
        }
    }
}
