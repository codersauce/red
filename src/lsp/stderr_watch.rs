//! Notices when a server answers edit after edit with the same problem on stderr.
//!
//! Healthy servers write to stderr too, so this stays quiet unless all of it holds:
//! - The server doesn't write a log there. A log repeats lines by design, and
//!   some servers log errors that don't affect their answers.
//! - The line names a problem.
//! - It came back after [`EDITS`] edits, over at least [`DURATION`]. A problem
//!   with half-typed code is gone sooner.

use std::time::{Duration, Instant};

const EDITS: u32 = 10;
const DURATION: Duration = Duration::from_secs(20);
/// An edit without the line for this long means that the server recovered.
const RECOVERY: Duration = Duration::from_secs(5);
/// A stuck server repeats few lines. Others aren't worth the memory.
const MAX_LINES: usize = 8;
const MAX_LINE_CHARS: usize = 4_096;

const PROBLEMS: &[&str] = &[
    "error",
    "fail",
    "refus",
    "reject",
    "cannot",
    "can't",
    "could not",
    "couldn't",
    "unable",
    "denied",
    "invalid",
    "missing",
    "not found",
    "corrupt",
    "mismatch",
    "panic",
    "unavailable",
    "unsupported",
    "exception",
    "timed out",
];

#[derive(Debug, Clone, PartialEq, Eq)]
/// A change in what a server keeps writing to stderr.
pub struct StderrProblem {
    /// The line without its numbers, so that it stays the same between edits.
    pub id: String,
    /// The latest full line, or `None` once the server recovered.
    pub line: Option<String>,
}

struct Line {
    id: String,
    text: String,
    edits: u32,
    last_edit: u64,
    first_seen: Instant,
    /// The first edit that the server hasn't answered with this line yet.
    unanswered: Option<Instant>,
    reported: bool,
}

#[derive(Default)]
pub(super) struct StderrWatch {
    edits: u64,
    writes_log: bool,
    lines: Vec<Line>,
    changes: Vec<StderrProblem>,
    latest: Option<Latest>,
}

/// The last line that names a problem, also from before the first edit.
struct Latest {
    text: String,
    /// The first edit since then. A server that still has the problem writes it again.
    unanswered: Option<Instant>,
}

impl StderrWatch {
    pub(super) fn edited(&mut self, now: Instant) {
        self.edits += 1;
        if let Some(latest) = &mut self.latest {
            latest.unanswered.get_or_insert(now);
        }
        for line in &mut self.lines {
            line.unanswered.get_or_insert(now);
        }
    }

    pub(super) fn wrote(&mut self, text: &str, now: Instant) {
        if self.writes_log {
            return;
        }
        let text = strip_escapes(text);
        if is_log_line(&text) {
            self.writes_log = true;
            self.latest = None;
            for line in std::mem::take(&mut self.lines) {
                self.recovered(line);
            }
            return;
        }
        if !names_problem(&text) {
            return;
        }
        let text: String = text.trim().chars().take(MAX_LINE_CHARS).collect();
        self.latest = Some(Latest {
            text: text.clone(),
            unanswered: None,
        });
        if self.edits == 0 {
            return;
        }
        let id = without_numbers(&text);
        let Some(line) = self.lines.iter_mut().find(|line| line.id == id) else {
            if self.lines.len() == MAX_LINES {
                let Some(old) = self.lines.iter().position(|line| !line.reported) else {
                    return;
                };
                self.lines.remove(old);
            }
            self.lines.push(Line {
                id,
                text,
                edits: 1,
                last_edit: self.edits,
                first_seen: now,
                unanswered: None,
                reported: false,
            });
            return;
        };
        line.unanswered = None;
        line.text = text;
        if line.last_edit == self.edits {
            return;
        }
        line.last_edit = self.edits;
        line.edits = line.edits.saturating_add(1);
        if !line.reported && line.edits >= EDITS && now - line.first_seen >= DURATION {
            line.reported = true;
            self.changes.push(StderrProblem {
                id: line.id.clone(),
                line: Some(line.text.clone()),
            });
        }
    }

    /// What may explain an empty answer: the last problem, unless the server seems to have
    /// recovered from it.
    pub(super) fn latest_problem(&self, now: Instant) -> Option<&str> {
        let latest = self.latest.as_ref()?;
        latest
            .unanswered
            .is_none_or(|edited| now.saturating_duration_since(edited) < RECOVERY)
            .then_some(latest.text.as_str())
    }

    /// Returns the next change to tell the user about.
    pub(super) fn poll(&mut self, now: Instant) -> Option<StderrProblem> {
        while let Some(index) = self.lines.iter().position(|line| {
            line.unanswered
                .is_some_and(|edited| now.saturating_duration_since(edited) >= RECOVERY)
        }) {
            let line = self.lines.remove(index);
            self.recovered(line);
        }
        (!self.changes.is_empty()).then(|| self.changes.remove(0))
    }

    #[cfg(test)]
    pub(super) fn age(&mut self, by: Duration) {
        for line in &mut self.lines {
            line.first_seen -= by;
        }
    }

    fn recovered(&mut self, line: Line) {
        if line.reported {
            self.changes.push(StderrProblem {
                id: line.id,
                line: None,
            });
        }
    }
}

/// Whether a line starts like a log entry: a date, a time or a level.
fn is_log_line(line: &str) -> bool {
    let line = line.trim_start();
    let bracketed = line.starts_with(['[', '(', '<']);
    let start = line.trim_start_matches(['[', '(', '<', ' ']);
    let digits = start.bytes().take_while(u8::is_ascii_digit).count();
    let after_digits = start[digits..].chars().next();
    if matches!(
        (digits, after_digits),
        (4, Some('-' | '/')) | (1 | 2, Some(':'))
    ) {
        return true;
    }
    let word = start
        .split(|character: char| !character.is_ascii_alphabetic())
        .next()
        .unwrap_or_default();
    let rest = &start[word.len()..];
    // `I[10:15:00.123]` and `E1224 10:15:00`
    if matches!(word, "T" | "D" | "V" | "I" | "W" | "E" | "F") {
        let rest = rest.strip_prefix('[').unwrap_or(rest);
        return rest.starts_with(|character: char| character.is_ascii_digit());
    }
    match word.to_ascii_lowercase().as_str() {
        "trace" | "debug" | "info" | "log" | "notice" | "warn" | "warning" => {
            !rest.starts_with(['_', '-', '/', '.'])
        }
        // "error: …" is also how a program without a log reports a problem.
        "error" | "fatal" | "critical" => bracketed,
        _ => false,
    }
}

fn names_problem(line: &str) -> bool {
    let line = line.to_lowercase();
    PROBLEMS.iter().any(|problem| {
        line.match_indices(problem)
            .any(|(start, _)| !line[..start].ends_with(char::is_alphanumeric))
    })
}

fn strip_escapes(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\x1b' {
            text.push(character);
        } else if characters.next_if_eq(&'[').is_some() {
            for character in characters.by_ref() {
                if character.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    text
}

/// Replaces counters, times, addresses and hashes.
fn without_numbers(line: &str) -> String {
    let mut id = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        let end = rest
            .find(|character: char| character.is_alphanumeric() != first.is_alphanumeric())
            .unwrap_or(rest.len());
        let (part, next) = rest.split_at(end);
        rest = next;
        let has_digit = part.bytes().any(|byte| byte.is_ascii_digit());
        let is_hash = part.len() >= 4 && part.bytes().all(|byte| byte.is_ascii_hexdigit());
        if has_digit && (is_hash || part.starts_with("0x")) {
            id.push('#');
            continue;
        }
        let mut in_number = false;
        for character in part.chars() {
            if !character.is_ascii_digit() {
                id.push(character);
            } else if !in_number {
                id.push('#');
            }
            in_number = character.is_ascii_digit();
        }
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "alpha lsp: store refused at /tools/v0.0.20/store";

    /// Writes the lines of each edit, one edit every `every`.
    fn answer(
        watch: &mut StderrWatch,
        start: Instant,
        every: Duration,
        edits: u32,
        lines: impl Fn(u32) -> Vec<String>,
    ) -> (Vec<StderrProblem>, Instant) {
        let mut found = Vec::new();
        let mut now = start;
        for edit in 0..edits {
            now += every;
            watch.edited(now);
            for line in lines(edit) {
                watch.wrote(&line, now + Duration::from_millis(50));
            }
            found.extend(watch.poll(now + Duration::from_millis(60)));
        }
        (found, now)
    }

    fn found(lines: impl Fn(u32) -> Vec<String>) -> Vec<StderrProblem> {
        let every = Duration::from_secs(1);
        answer(
            &mut StderrWatch::default(),
            Instant::now(),
            every,
            100,
            lines,
        )
        .0
    }

    #[test]
    fn a_problem_after_every_edit_is_reported_once_until_the_server_recovers() {
        let mut watch = StderrWatch::default();
        let second = Duration::from_secs(1);
        let (problems, now) = answer(&mut watch, Instant::now(), second, 100, |_| {
            vec![LINE.into(), LINE.into()]
        });
        let [problem] = problems.as_slice() else {
            panic!("{problems:?}");
        };
        assert_eq!(problem.line.as_deref(), Some(LINE));

        // A pause isn't a recovery. An edit without the line is.
        let later = now + Duration::from_secs(600);
        assert_eq!(watch.poll(later), None);
        watch.edited(later);
        assert_eq!(watch.poll(later + second), None);
        let recovered = watch.poll(later + RECOVERY).unwrap();
        assert_eq!((recovered.id, recovered.line), (problem.id.clone(), None));
        assert_eq!(watch.poll(later + RECOVERY * 9), None);

        let (problems, _) = answer(&mut watch, later + RECOVERY, second, 100, |_| {
            vec![LINE.into()]
        });
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn the_latest_problem_counts_until_an_edit_goes_by_without_it() {
        let now = Instant::now();
        let mut watch = StderrWatch::default();
        watch.wrote("listening for a client", now);
        assert_eq!(watch.latest_problem(now), None);
        watch.wrote(LINE, now);
        let later = now + RECOVERY * 9;
        assert_eq!(watch.latest_problem(later), Some(LINE));

        watch.edited(later);
        assert_eq!(watch.latest_problem(later), Some(LINE));
        assert_eq!(watch.latest_problem(later + RECOVERY), None);
        watch.wrote("cannot open the index", later + RECOVERY);
        let problem = watch.latest_problem(later + RECOVERY * 2);
        assert_eq!(problem, Some("cannot open the index"));

        // It writes a log after all.
        watch.wrote("[ERROR] could not parse a file", later + RECOVERY);
        assert_eq!(watch.latest_problem(later + RECOVERY), None);
    }

    #[test]
    fn numbers_times_and_addresses_do_not_make_a_line_new() {
        let problems = found(|edit| {
            vec![format!(
                "request {edit} failed after {}ms at 0x7f{edit:04x} ({:08x})",
                edit * 7,
                edit * 7919
            )]
        });
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].line.as_ref().unwrap().starts_with("request 2"));
    }

    #[test]
    fn different_problems_are_reported_on_their_own() {
        let problems = found(|_| vec![LINE.into(), "cannot open the index".into()]);
        assert_eq!(problems.len(), 2);
        let changing = found(|edit| {
            let name = char::from_u32('a' as u32 + edit % 26).unwrap();
            vec![format!("cannot find {}", String::from(name).repeat(3))]
        });
        assert_eq!(changing, []);
    }

    #[test]
    fn a_problem_that_is_gone_soon_is_not_reported() {
        let mut watch = StderrWatch::default();
        let fast = Duration::from_millis(100);
        let (problems, now) = answer(&mut watch, Instant::now(), fast, 60, |_| {
            vec!["error: unexpected end of input".into()]
        });
        assert_eq!(problems, []);
        let (problems, _) = answer(&mut watch, now, fast, 100, |_| Vec::new());
        assert_eq!(problems, []);
        assert!(watch.lines.is_empty());
        // Without edits, the line isn't an answer to one.
        for _ in 0..100 {
            watch.wrote(LINE, Instant::now());
        }
        assert_eq!(watch.poll(now + RECOVERY * 9), None);
    }

    #[test]
    fn harmless_lines_and_logs_stay_quiet() {
        for lines in [
            vec!["textDocument/didChange a.rs"],
            vec!["indexing 12 files, 0 done"],
            // Lines that belong to a log entry have no level of their own.
            vec![
                "I[10:15:00.123] ASTWorker building file /a/main.c version 3 with command ",
                "[/a]",
                "/usr/bin/cc -ferror-limit=19 -Werror -c main.c",
                "E[10:15:00.125] IncludeCleaner: Failed to get an entry for resolved path ''",
            ],
            vec![
                "2026-12-24T10:15:00.123-03:00 ERROR failed fetching the workspace",
                "error: unclosed table, expected `]`",
            ],
            vec!["2026/12/24 10:15:00 go/packages.Load failed: no module"],
            vec!["\u{1b}[2m10:15:00\u{1b}[0m \u{1b}[31mERROR\u{1b}[0m cannot read"],
            vec!["[Error - 10:15:00 AM] Request textDocument/hover failed."],
            vec!["[error] cannot find the project"],
            vec!["E1224 10:15:00.123 1 main.cc:3] cannot open the index"],
            vec!["WARN: cannot find the project"],
            vec!["info: 0 errors"],
        ] {
            let problems = found(|_| lines.iter().map(ToString::to_string).collect());
            assert_eq!(problems, [], "{lines:?}");
        }
    }

    #[test]
    fn a_log_that_starts_late_withdraws_the_report() {
        let problems = found(|edit| {
            let line = if edit < 50 { LINE } else { "INFO indexed" };
            vec![line.into()]
        });
        assert_eq!(problems.len(), 2);
        assert_eq!(problems[1].line, None);
    }

    #[test]
    fn problems_of_a_program_without_a_log_are_recognized() {
        for line in [
            LINE,
            "error: cannot open the store",
            "Error reading /a/b: permission denied",
            "store 0.0.20 is invalid",
            "Traceback: KeyError, exception in handler",
        ] {
            assert!(!is_log_line(line), "{line}");
            assert_eq!(found(|_| vec![line.into()]).len(), 1, "{line}");
        }
    }
}
