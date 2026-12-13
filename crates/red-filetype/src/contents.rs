//! The content stage runs only after all name rules decline. Neovim samples
//! the first 100 lines and the last line, including for shell wrappers.
use std::borrow::Cow;

use super::{Context, Detection, Dialect, Document, Input, Origin, Selection, generated};

impl Context<'_> {
    pub(super) fn contents(&self) -> Option<Detection> {
        let first = self.doc.first();
        if self.doc.count == 1 && first.is_empty() {
            return None;
        }
        let line = first.strip_prefix('\u{feff}').unwrap_or(&first);
        if line.starts_with("#!") {
            return self.hashbang(line);
        }
        if line == ":" {
            let mut dialect = Dialect::None;
            let id = self.shell("", &mut dialect, true)?;
            return Some(Detection {
                dialect,
                ..Detection::new(id, Origin::Contents)
            });
        }
        let id = self.text_signature()?;
        Some(Detection::new(id, Origin::Contents))
    }

    fn hashbang(&self, line: &str) -> Option<Detection> {
        let program = if self.doc.line(2).starts_with("exec wish") {
            "wish"
        } else {
            parse_interpreter(line, self.detector.extended_env)?
        };
        let selectors = &self.detector.interpreters;
        let versionless = versionless(program);
        if let Some(id) = selectors
            .get(program)
            .or_else(|| versionless.and_then(|p| selectors.get(p)))
        {
            return Some(Detection::new(id, Origin::Configured));
        }

        let mut dialect = Dialect::None;
        let ft = if re!(r"^(?:bash[0-9]*|dash|ksh[0-9]*|sh)\b").is_match(program) {
            self.shell(line, &mut dialect, true)?
        } else if re!(r"^t?csh\b").is_match(program) {
            self.c_shell(program.starts_with('t'), true)?
        } else if let Some((_, id)) = generated::INTERPRETERS
            .iter()
            .find(|(p, _)| p.matches(program))
        {
            *id
        } else {
            // An interpreter can also be a registered file extension.
            if let Some(id) = self
                .default_for(selectors, program)
                .or_else(|| versionless.and_then(|p| self.default_for(selectors, p)))
            {
                return Some(Detection::new(id, Origin::Shebang));
            }
            let Selection::Done(mut result) = self.extension(program)? else {
                return None;
            };
            if !self.allows(selectors, result.filetype.as_deref()?) {
                return None;
            }
            result.origin = Origin::Shebang;
            return Some(result);
        };
        self.allows(selectors, ft).then(|| Detection {
            dialect,
            ..Detection::new(ft, Origin::Shebang)
        })
    }

    pub(super) fn shell(
        &self,
        name: &str,
        dialect: &mut Dialect,
        sample: bool,
    ) -> Option<&'static str> {
        if self.ignored() {
            return None;
        }
        // The dialect check requires a word boundary after at least two
        // characters following "#!". Bare "#!bash" selects sh without metadata.
        let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
        let contains = |s: &str| {
            name == s
                || (name.starts_with("#!")
                    && name.match_indices(s).any(|(i, _)| {
                        i >= 4
                            && !word(&name.as_bytes()[i - 1])
                            && !name.as_bytes().get(i + s.len()).is_some_and(word)
                    }))
        };
        let id = if contains("csh") {
            "csh"
        } else if contains("tcsh") {
            "tcsh"
        } else if contains("zsh") {
            "zsh"
        } else {
            if contains("ksh") {
                *dialect = Dialect::Shell("ksh");
            } else if self.detector.config.flag("bash_is_sh")
                || contains("bash")
                || contains("bash2")
            {
                *dialect = Dialect::Shell("bash");
            } else if contains("dash") || contains("sh") {
                *dialect = Dialect::Shell("sh");
            }
            "sh"
        };
        Some(if self.doc.tcl_wrapper(sample) {
            "tcl"
        } else {
            id
        })
    }

    pub(super) fn c_shell(&self, tcsh: bool, sample: bool) -> Option<&str> {
        if self.ignored() {
            return None;
        }
        if self.doc.tcl_wrapper(sample) {
            return Some("tcl");
        }
        if tcsh {
            return Some("tcsh");
        }
        let default = if !sample && self.detector.environment.shell.contains("tcsh") {
            "tcsh"
        } else {
            "csh"
        };
        Some(self.detector.config.name("filetype_csh").unwrap_or(default))
    }

    fn text_signature(&self) -> Option<&'static str> {
        let doc = self.doc;
        let mut lines: Vec<_> = doc.lines(100).collect();
        if doc.count > 100 && !matches!(doc.input, Input::Prefix) {
            lines.push(doc.last());
        }
        let first = &lines[0];
        // In 0.12.6 the multi-line Vim regex for "emulate" does not
        // match the Lua string. A lone emulate command remains untyped.
        if is_diff(&lines) {
            return Some("diff");
        }
        if lines
            .iter()
            .any(|s| s.contains("dnl") && re!(r"^\s*dnl\b").is_match(s))
        {
            return Some("m4");
        }
        if self.detector.environment.term == "amiga"
            && (first.starts_with(';') || first.to_lowercase().starts_with(".bra"))
        {
            return Some("amiga");
        }
        if first.starts_with("__libc_start_main")
            || (first.contains("execve(") && re!(r"^[0-9:. ]*execve\(").is_match(first))
        {
            return Some("strace");
        }
        if lines.len() >= 4 {
            if is_zone(&lines[..4].concat()) {
                return Some("bindzone");
            }
            if lines[..3]
                .windows(2)
                .any(|pair| pair[0].contains("|*") && pair[1].contains("VRC "))
            {
                return Some("baan");
            }
        }
        if first == "Flat profile:"
            && lines.len() >= 3
            && lines[1].is_empty()
            && lines[2].starts_with("Each sample counts as ")
            && lines[2].ends_with(" seconds.")
        {
            return Some("gprof");
        }
        for &(from, through, ref pattern, filetype) in generated::TEXT {
            if from == -1 {
                if !matches!(doc.input, Input::Prefix) && pattern.matches(lines.last()?) {
                    return Some(filetype);
                }
            } else if (from..=through).any(|n| {
                lines
                    .get(n as usize - 1)
                    .is_some_and(|s| pattern.matches(s))
            }) {
                return Some(filetype);
            }
        }
        if lines
            .iter()
            .any(|s| s.starts_with("Index:") && re!(r"^Index:\s+\S+$").is_match(s))
        {
            return Some("diff");
        }
        if re!(r"[a-zA-Z]{2}_[a-zA-Z]{2}(?:$|[.@]|(?:i18n|POSIX)$|translit_)").is_match(self.path.name)
            && lines.iter().take(100).any(|s| re!(r"^LC_(?:IDENTIFICATION|CTYPE|COLLATE|MONETARY|NUMERIC|TIME|MESSAGES|PAPER|TELEPHONE|MEASUREMENT|NAME|ADDRESS)$").is_match(s)) {
            return Some("fdcc");
        }
        None
    }
}

impl Document<'_> {
    fn tcl_wrapper(&self, sample: bool) -> bool {
        let mut continued = false;
        let mut check = |line: Cow<'_, str>| {
            let matched = !continued
                && line
                    .as_bytes()
                    .windows(4)
                    .any(|s| s.eq_ignore_ascii_case(b"exec"))
                && re!(r"(?i)exec\s+.*\b(?:tclsh|wish)").is_match(&line);
            continued = line.trim_start().starts_with('#') && line.ends_with('\\');
            matched
        };
        if sample {
            self.lines(100).skip(1).any(&mut check) || (self.count > 100 && check(self.last()))
        } else {
            self.lines(usize::MAX).skip(1).any(check)
        }
    }
}

/// Return the base name only for a wholly numeric interpreter version.
pub fn versionless(program: &str) -> Option<&str> {
    program.find(|c: char| c.is_ascii_digit()).and_then(|i| {
        program[i..]
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
            .then_some(&program[..i])
    })
}

/// Parses words without evaluating a shell, including common env flags
/// supported by Red and numeric versions. Quoted commands stay opaque.
pub fn interpreter(line: &str) -> Option<&str> {
    parse_interpreter(line, true)
}

fn parse_interpreter(line: &str, extended_env: bool) -> Option<&str> {
    let command = line.strip_prefix("#!")?.trim_start();
    fn base(s: &str) -> Option<&str> {
        s.rsplit(['/', '\\']).next()
    }
    if command.as_bytes().get(1) == Some(&b':') {
        return base(command)?
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next();
    }
    let mut words = command.split_ascii_whitespace();
    let executable = words.next()?;
    let program = base(executable)?;
    if program != "env" {
        return Some(if program == executable {
            program.trim_end_matches(|ch: char| !ch.is_alphanumeric() && ch != '_')
        } else {
            program
        });
    }
    while let Some(word) = words.next() {
        let word = word.strip_prefix("--split-string=").unwrap_or(word);
        match word {
            "" | "--split-string" | "--ignore-environment" => continue,
            "-u" | "--unset" | "-C" | "--chdir" if extended_env => {
                words.next()?;
            }
            "--" if extended_env => return base(words.next()?),
            "env" => return None,
            _ if extended_env && (word.starts_with("--unset=") || word.starts_with("--chdir=")) => {
                continue;
            }
            _ if word.starts_with('-') && word[1..].bytes().all(|b| matches!(b, b'i' | b'S')) => {
                continue;
            }
            _ if word.starts_with('-') => return None,
            _ if word.contains('=') => continue,
            _ => return base(word),
        }
    }
    None
}

pub(super) fn is_zone(s: &str) -> bool {
    s.contains("$ORIGIN")
        || s.contains("$TTL")
        || re!(r"^; <<>> DiG [0-9.]+.* <<>>|IN\s+SOA").is_match(s)
}

fn is_diff(lines: &[Cow<'_, str>]) -> bool {
    let at = |i: usize, s: &str| lines.get(i).is_some_and(|line| line.starts_with(s));
    at(0, "--- ") && at(1, "+++ ")
        || at(0, "*** ") && at(1, "--- ")
        || at(0, "* looking for ") && at(1, "* comparing to ")
        || at(0, "=== ")
            && (at(1, "--- ") && at(2, "+++ ")
                || at(
                    1,
                    "==================================================================",
                ) && at(2, "--- ")
                    && at(3, "+++")
                || ["removed", "added", "renamed", "modified"]
                    .iter()
                    .any(|s| lines[0][4..].starts_with(s)))
}
