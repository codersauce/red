//! How the shell in a terminal reads a line.
//!
//! Red compares commands with the user's rules as Bash reads them. A terminal of the user's
//! runs their own shell, which can take the same line for something else.

/// The shells that Red knows, by what sets them apart here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shell {
    /// Bash, and the ones that differ from it only in what they refuse.
    Bash,
    Zsh,
    Fish,
    Unknown,
}

impl Shell {
    /// From the name of its program, which can end with a version, as in `zsh-5.9`.
    fn named(name: Option<&str>) -> Self {
        let name = name.unwrap_or_default();
        match name.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-')) {
            "bash" | "sh" | "dash" | "ksh" => Self::Bash,
            "zsh" => Self::Zsh,
            "fish" => Self::Fish,
            _ => Self::Unknown,
        }
    }
}

/// A line as one shell reads it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reading {
    /// The same line for Bash, without escapes that hide a word.
    pub(crate) line: String,
    /// The shell reads the line as Bash does. Otherwise `line` is only the best guess.
    pub(crate) is_sure: bool,
}

/// Reads `line` for the shell with this program name.
pub(crate) fn read(shell: Option<&str>, line: &str) -> Reading {
    let shell = Shell::named(shell);
    let mut reader = Reader {
        shell,
        text: line.chars().collect(),
        at: 0,
        open: Vec::new(),
        escaped: 0,
        part: Part::Start,
        word: 0,
        is_in_case: false,
        around: Vec::new(),
        line: String::with_capacity(line.len()),
        is_sure: shell != Shell::Unknown && !runs_escaped_text(line),
    };
    while reader.at < reader.text.len() {
        reader.step();
    }
    Reading {
        is_sure: reader.is_sure && reader.open.is_empty(),
        line: reader.line,
    }
}

/// Whether the line gives another shell a text to run in which more could be escaped.
fn runs_escaped_text(line: &str) -> bool {
    line.contains(['\\', '#'])
        && line
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| {
                matches!(
                    super::terminal::fold_case(word).as_str(),
                    "eval" | "source" | "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish"
                )
            })
}

/// Where a character is in its command.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Before the name.
    Start,
    Name,
    /// The file of a redirection before the name.
    File,
    Arguments,
}

/// How far to look for the end of braces. Longer ones are a doubt.
const MAX_BRACES: usize = 256;

/// Words with a command after them.
const BEFORE_COMMANDS: [&str; 22] = [
    "if",
    "then",
    "elif",
    "else",
    "while",
    "until",
    "do",
    "time",
    "!",
    "{",
    "and",
    "or",
    "not",
    "begin",
    "command",
    "builtin",
    "exec",
    "env",
    "nohup",
    "noglob",
    "nocorrect",
    "eval",
];

struct Reader {
    shell: Shell,
    text: Vec<char>,
    at: usize,
    /// The quotes and brackets that the text is in, the innermost one last.
    open: Vec<char>,
    /// The end of the last escape. What it escapes begins and ends nothing.
    escaped: usize,
    part: Part,
    /// Where the word began.
    word: usize,
    is_in_case: bool,
    /// `part` and `word` of the commands around this one.
    around: Vec<(Part, usize)>,
    line: String,
    is_sure: bool,
}

impl Reader {
    /// Notes which part of a command begins or ends here.
    fn follow(&mut self) {
        let c = self.text[self.at];
        let before = self.before();
        let is_redirection = matches!(c, '<' | '>')
            || matches!(c, '&' | '|') && matches!(before, Some('<' | '>'))
            || c == '&' && self.peek(1) == Some('>');
        let ends_command = !is_redirection && ";&|()\n".contains(c);
        if c.is_whitespace() || ends_command || is_redirection {
            if self.part == Part::Name {
                let word: String = self.text[self.word..self.at].iter().collect();
                // Its `)` could be taken for the end of what is around it.
                self.is_in_case |= word == "case";
                self.doubt_if(word == "case" && !self.open.is_empty());
                let is_before = BEFORE_COMMANDS.contains(&word.as_str())
                    || self.is_assignment()
                    // `2>file`
                    || is_redirection && word.chars().all(|c| c.is_ascii_digit());
                self.part = if is_before {
                    Part::Start
                } else {
                    Part::Arguments
                };
            } else if self.part == Part::File && self.at > self.word {
                self.part = Part::Start;
            }
            if ends_command {
                self.part = Part::Start;
            } else if is_redirection && self.part != Part::Arguments {
                self.part = Part::File;
                self.word = self.at + 1;
            } else if self.part == Part::File {
                self.word = self.at + 1;
            }
        } else if self.part == Part::Start {
            self.part = Part::Name;
            self.word = self.at;
        }
    }

    /// Whether the word is `X=1`, as far as it was read.
    fn is_assignment(&self) -> bool {
        let word = &self.text[self.word..self.at];
        let name = word
            .iter()
            .take_while(|c| c.is_alphanumeric() || **c == '_');
        let name = name.count();
        name > 0 && matches!(&word[name..], ['=', ..] | ['+', '=', ..])
    }

    /// What is here can stand for any command.
    fn hides_name(&self) -> bool {
        self.part == Part::Name && !self.is_assignment()
    }

    /// A command begins inside this one.
    fn enter(&mut self, bracket: char) {
        self.open.push(bracket);
        self.around.push((self.part, self.word));
        self.part = Part::Start;
    }

    fn leave(&mut self, bracket: char) {
        if self.open.last() == Some(&bracket) {
            self.open.pop();
            if let Some((part, word)) = self.around.pop() {
                (self.part, self.word) = (part, word);
            }
        }
    }

    /// Whether the braces that open here make several words of one. In fish, they can also make
    /// one of several.
    fn joins_or_splits(&self) -> bool {
        // `{ ls; }`
        let is_first = self.part == Part::Name && self.word == self.at;
        if is_first && self.peek(1).is_some_and(char::is_whitespace) {
            return false;
        }
        let mut depth = 0;
        let mut text = self.text.iter().enumerate().skip(self.at);
        for (at, c) in text.by_ref().take(MAX_BRACES) {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' => return true,
                '.' if self.text.get(at + 1) == Some(&'.') => return true,
                // A bracket in quotes or after a backslash ends nothing.
                '"' | '\'' | '\\' => return true,
                c if self.shell == Shell::Fish && (c.is_whitespace() || ";|&".contains(*c)) => {
                    return true
                }
                _ => {}
            }
            if depth == 0 {
                return false;
            }
        }
        text.next().is_some()
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.text.get(self.at + ahead).copied()
    }

    /// Takes over so many characters as they are.
    fn keep(&mut self, count: usize) {
        let end = (self.at + count).min(self.text.len());
        self.line.extend(&self.text[self.at..end]);
        self.at = end;
    }

    fn doubt_if(&mut self, is_doubtful: bool) {
        self.is_sure &= !is_doubtful;
    }

    /// The character before this one. An escaped one counts as a letter.
    fn before(&self) -> Option<char> {
        let before = self.text[self.at.checked_sub(1)?];
        Some(if self.escaped == self.at { 'a' } else { before })
    }

    /// Whether a word can start here.
    fn is_at_word(&self) -> bool {
        self.before()
            .is_none_or(|c| c.is_whitespace() || ";&|()<>`".contains(c))
    }

    fn step(&mut self) {
        let (is_zsh, is_fish) = (self.shell == Shell::Zsh, self.shell == Shell::Fish);
        let next = self.peek(1);
        let is_quoted = self.open.last() == Some(&'"');
        let part = self.part;
        if !matches!(self.open.last(), Some('"' | '{')) {
            self.follow();
        }
        // In `${x:-'a'}` it depends on the quotes around it what these are.
        self.doubt_if(self.open.last() == Some(&'{') && matches!(self.text[self.at], '\'' | '\\'));
        match self.text[self.at] {
            '\\' => self.escape(is_quoted),
            '$' => self.expansion(is_quoted),
            '"' => {
                if is_quoted {
                    self.open.pop();
                } else {
                    self.open.push('"');
                }
                self.keep(1);
            }
            '`' => {
                self.doubt_if(is_fish);
                if self.open.last() == Some(&'`') {
                    self.leave('`');
                } else {
                    self.doubt_if(self.hides_name());
                    self.enter('`');
                }
                self.keep(1);
            }
            '}' => {
                if self.open.last() == Some(&'{') {
                    self.open.pop();
                }
                self.keep(1);
            }
            '!' => {
                self.doubt_if(!is_fish && next.is_some_and(|c| "\"'(".contains(c)));
                self.keep(1);
            }
            _ if is_quoted => self.keep(1),
            '\'' => self.single_quotes(),
            '(' => {
                let is_group = part == Part::Start;
                let is_file = matches!(self.before(), Some('<' | '>'));
                // Elsewhere, fish runs what is inside, and zsh can do so too. A group is an
                // error in fish, so nothing runs.
                self.doubt_if((is_fish || is_zsh && !is_file) && !is_group);
                self.enter('(');
                self.keep(1);
            }
            ')' => {
                let is_pattern = self.is_in_case && self.open.is_empty();
                self.doubt_if(self.open.last() != Some(&'(') && !is_pattern);
                self.leave('(');
                self.keep(1);
            }
            '{' => {
                self.doubt_if(self.joins_or_splits());
                self.keep(1);
            }
            '*' | '?' | '[' => {
                // `[` is a command, too.
                let is_test = self.text[self.word..=self.at].iter().all(|c| *c == '[');
                self.doubt_if(self.hides_name() && !is_test);
                // Up to the `]`, this is all one word in fish, even with a `;` inside.
                self.doubt_if(is_fish && self.text[self.at] == '[' && !self.is_at_word());
                self.keep(1);
            }
            '#' if self.is_at_word() => self.comment(),
            '#' => {
                // After `\ ` or `\;`, fish takes the rest of the line for a part of the word.
                self.doubt_if(is_fish && self.escaped == self.at);
                self.keep(1);
            }
            '=' => {
                // `=ls` is the path of `ls`.
                let is_path = self.is_at_word() || self.before() == Some('=');
                let is_operator = next.is_none_or(|c| c.is_whitespace() || "=~".contains(c));
                self.doubt_if(is_zsh && is_path && !is_operator);
                self.keep(1);
            }
            '<' => {
                // `<1-9>` stands for file names.
                let is_range = next.is_some_and(|c| c.is_ascii_digit() || c == '-');
                self.doubt_if(is_zsh && is_range);
                self.keep(1);
            }
            '&' => {
                let ends =
                    |c: Option<char>| c.is_none_or(|c| c.is_whitespace() || ";&|<>()".contains(c));
                let is_in_word = !ends(self.before()) && !ends(next);
                self.doubt_if(next == Some('|') || is_fish && is_in_word);
                self.keep(1);
            }
            _ => self.keep(1),
        }
    }

    fn escape(&mut self, is_quoted: bool) {
        let is_fish = self.shell == Shell::Fish;
        match self.peek(1) {
            // The line goes on.
            None => {
                self.doubt_if(true);
                self.keep(1);
            }
            // Ends nothing, neither here nor in Bash.
            Some('`') if is_quoted && is_fish => {
                self.line.push_str(r"\\\`");
                self.at += 2;
            }
            Some(c) if c.is_alphanumeric() && !is_quoted && is_fish => {
                self.doubt_if(true);
                self.at += 1;
                let decoded = self.decode();
                self.push_quoted(&decoded.to_string());
            }
            Some(_) => self.keep(2),
        }
        self.escaped = self.at;
    }

    /// Reads what follows a backslash in fish and in `$'...'`.
    fn decode(&mut self) -> char {
        let c = self.text[self.at];
        self.at += 1;
        let (digits, radix) = match c {
            'x' | 'X' => (2, 16),
            'u' => (4, 16),
            'U' => (8, 16),
            '0'..='7' => {
                self.at -= 1;
                (3, 8)
            }
            'c' => {
                let key = self.peek(0).unwrap_or('@');
                self.at += 1;
                return char::from(key as u8 & 0x1f);
            }
            'a' => return '\u{7}',
            'b' => return '\u{8}',
            'e' | 'E' => return '\u{1b}',
            'f' => return '\u{c}',
            'n' => return '\n',
            'r' => return '\r',
            't' => return '\t',
            'v' => return '\u{b}',
            other => return other,
        };
        let mut code = None;
        for _ in 0..digits {
            let Some(digit) = self.peek(0).and_then(|c| c.to_digit(radix)) else {
                break;
            };
            code = Some(code.unwrap_or(0) * radix + digit);
            self.at += 1;
        }
        code.map_or(c, |code| {
            char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
        })
    }

    /// Adds a text that Bash takes for exactly this.
    fn push_quoted(&mut self, text: &str) {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
        if !text.is_empty() && text.chars().all(is_plain) {
            self.line.push_str(text);
        } else {
            self.line.push('\'');
            self.line.push_str(&text.replace('\'', r#"'"'"'"#));
            self.line.push('\'');
        }
    }

    fn single_quotes(&mut self) {
        let start = self.at;
        let mut content = String::new();
        let mut is_same = true;
        self.at += 1;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            match c {
                '\'' => {
                    // An older Bash looks for earlier commands in all of `"$(echo 'x!')"`.
                    let recalls = self.open.contains(&'"') && content.contains('!');
                    self.doubt_if(self.shell != Shell::Fish && recalls);
                    if is_same {
                        self.line.extend(&self.text[start..self.at]);
                    } else {
                        self.push_quoted(&content);
                    }
                    return;
                }
                '\\' if self.shell == Shell::Fish && matches!(self.peek(0), Some('\'' | '\\')) => {
                    is_same = false;
                    // For Bash, the quotes end there.
                    self.doubt_if(self.peek(0) == Some('\''));
                    content.extend(self.peek(0));
                    self.at += 1;
                }
                _ => content.push(c),
            }
        }
        self.doubt_if(true);
        self.line.extend(&self.text[start..]);
    }

    fn expansion(&mut self, is_quoted: bool) {
        let (is_zsh, is_fish) = (self.shell == Shell::Zsh, self.shell == Shell::Fish);
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let is_text = self.peek(1).is_none_or(|c| c.is_whitespace() || c == '"');
        self.doubt_if(self.hides_name() && !is_text);
        match self.peek(1) {
            Some('\'') if !is_quoted => {
                self.doubt_if(true);
                if is_fish {
                    return self.keep(1);
                }
                self.at += 2;
                let mut content = String::new();
                while let Some(c) = self.peek(0) {
                    self.at += 1;
                    match c {
                        '\'' => break,
                        '\\' if self.peek(0).is_some() => content.push(self.decode()),
                        _ => content.push(c),
                    }
                }
                self.push_quoted(&content);
            }
            Some('(') => {
                self.enter('(');
                self.keep(2);
                if self.peek(0) == Some('(') {
                    // Numbers, and an error in fish.
                    self.enter('(');
                    self.part = Part::Arguments;
                    self.keep(1);
                }
            }
            Some('{') => {
                self.open.push('{');
                self.keep(2);
                // `${#x}` is the length of `x`.
                if self.peek(0) == Some('#') && self.peek(1).is_some_and(is_name) {
                    self.keep(1);
                }
                let start = self.at;
                if matches!(self.peek(0), Some('@' | '*')) {
                    self.keep(1);
                }
                while self.peek(0).is_some_and(is_name) {
                    self.keep(1);
                }
                let is_shared = match self.peek(0) {
                    Some(c) if "}-+=?#%/".contains(c) => true,
                    Some(':') => self
                        .peek(1)
                        .is_some_and(|c| "-+=?".contains(c) || c.is_ascii_digit()),
                    _ => false,
                };
                // Fish takes none of these and runs nothing.
                self.doubt_if(self.at == start || is_zsh && !is_shared);
                if self.peek(0) == Some('#') {
                    self.keep(1);
                }
            }
            Some(c) if is_name(c) => {
                self.keep(1);
                while self.peek(0).is_some_and(is_name) {
                    self.keep(1);
                }
                // `$x[1]` is a part of `x`, and `$x:u` changes it.
                let is_part = self.peek(0) == Some('[');
                let is_changed = self.peek(0) == Some(':')
                    && self.peek(1).is_some_and(|c| c.is_ascii_alphabetic());
                self.doubt_if((is_fish || is_zsh) && is_part || is_zsh && is_changed);
            }
            Some('#') => {
                let is_length = self.peek(2).is_some_and(|c| is_name(c) || c == '{');
                self.doubt_if(is_fish || is_zsh && is_length);
                self.keep(2);
            }
            None => self.keep(1),
            Some(c) => {
                let is_plain = c.is_whitespace() || is_quoted && c == '"';
                // Fish takes neither `$?` nor `$$`, but `$$x` is what the variable named in
                // `x` holds.
                let is_no_name = |c: char| c.is_ascii() && !is_name(c) && c != '$';
                let is_error = c == '?' || c == '$' && self.peek(2).is_none_or(is_no_name);
                self.doubt_if(
                    is_fish && !is_plain && !is_error
                        || is_zsh && "+=^~".contains(c)
                        || c == '['
                        || c == '"' && !is_quoted,
                );
                self.keep(if "?$!@*-".contains(c) { 2 } else { 1 });
            }
        }
    }

    fn comment(&mut self) {
        if self.shell == Shell::Zsh {
            // At its prompt, zsh has no comments unless the user turns them on.
            self.doubt_if(true);
            self.line.push_str("'#'");
            self.at += 1;
            return;
        }
        let is_plain = self.before().is_none_or(|c| c.is_whitespace() || c == ';');
        self.doubt_if(!is_plain || !self.open.is_empty());
        let rest = &self.text[self.at..];
        let end = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
        self.keep(end);
    }
}

#[cfg(test)]
#[path = "shell_line_tests.rs"]
mod tests;
