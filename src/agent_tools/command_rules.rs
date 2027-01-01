//! The user's rules for an agent's commands, applied to those in Red's terminals.
//!
//! An agent compares these rules only with its own shell tool, and it has no request that
//! judges a command, so Red compares them itself. It never allows more than the agent
//! would: a doubt becomes a question. What a script, an alias or `make` runs is out of
//! sight for both.
//!
//! Each agent's module reads its settings into [`Rules`].

use super::{presentation::label, terminal::fold_case};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tree_sitter::{Node, Parser};

/// How long the files that a command may use can take. A network folder may never answer.
const FILES_LIMIT: Duration = Duration::from_secs(2);

/// What the rules say about a command line, mildest first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Verdict {
    Clear,
    /// Red could not tell.
    Unknown,
    /// The rule that asks.
    Ask(String),
    /// The rule that denies.
    Deny(String),
}

/// The rules that an agent reports, from all of its settings files.
#[derive(Debug, Default)]
pub(crate) struct Rules {
    /// The agent has reported its rules in a form that Red knows.
    pub known: bool,
    /// Something applies to commands that Red can't compare, such as the user's own hook.
    pub unclear: bool,
    pub deny: Vec<Rule>,
    pub ask: Vec<Rule>,
    /// Paths that the agent may not use freely. It applies them to some commands too.
    pub files: Vec<String>,
    /// A pattern can also match a whole line of several commands, and a command together
    /// with its redirects.
    pub whole_lines: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Rule {
    /// As in the settings.
    text: String,
    pattern: String,
    /// Rules that come before this one and decide instead of it.
    earlier: Vec<Earlier>,
}

#[derive(Debug, Clone)]
pub(crate) struct Earlier {
    pub pattern: String,
    /// It counts only for a line that is a single command.
    pub alone: bool,
}

impl Rule {
    pub fn new(text: &str, pattern: impl Into<String>) -> Self {
        Self {
            text: label(text, 128),
            pattern: pattern.into(),
            earlier: Vec::new(),
        }
    }

    pub fn after(self, earlier: Vec<Earlier>) -> Self {
        Self { earlier, ..self }
    }

    fn comes_too_late(&self, command: &str, is_alone: bool) -> bool {
        self.earlier.iter().any(|earlier| {
            (is_alone || !earlier.alone) && Self::new("", earlier.pattern.as_str()).matches(command)
        })
    }

    /// `*` stands for any text. Only one at the end, after a space, also for none at all.
    pub fn matches(&self, command: &str) -> bool {
        let pattern = &self.pattern;
        let name = name_length(command);
        let fits = |part: &str, at: usize| {
            let text = command.as_bytes().get(at..at + part.len());
            text.is_some_and(|text| {
                let mut pairs = part.bytes().zip(text).enumerate();
                pairs.all(|(i, (c, other))| same(c, *other, at + i < name))
            })
        };
        if let Some(start) = pattern.strip_suffix(" *") {
            if !start.contains('*') && start.len() == command.len() && fits(start, 0) {
                return true;
            }
        }
        let mut parts = pattern.split('*');
        let Some(start) = parts.next().filter(|start| fits(start, 0)) else {
            return false;
        };
        let mut at = start.len();
        let Some(end) = parts.next_back() else {
            return at == command.len();
        };
        for part in parts {
            let found = (at..name).find(|at| fits(part, *at)).or_else(|| {
                let from = at.max(name);
                Some(from + command.get(from..)?.find(part)?)
            });
            let Some(found) = found else {
                return false;
            };
            at = found + part.len();
        }
        at + end.len() <= command.len() && fits(end, command.len() - end.len())
    }

    /// Whether `git p*` could become a command that the rule matches. The shell replaces it
    /// with the names of files, which can be any text.
    fn may_match(&self, command: &str) -> bool {
        let expanded = widen(command);
        let bare = self.pattern.strip_suffix(" *").unwrap_or(&self.pattern);
        let name = name_length(&expanded);
        overlap(&self.pattern, &expanded, name) || overlap(bare, &expanded, name)
    }
}

/// How much of a command is its name. On a Mac, `GIT` starts `git`, so its case doesn't
/// count, unlike that of a variable, as in `X=1`.
fn name_length(command: &str) -> usize {
    let length = command.find(char::is_whitespace).unwrap_or(command.len());
    if command[..length].contains('=') {
        0
    } else {
        length
    }
}

fn same(left: u8, right: u8, is_name: bool) -> bool {
    left == right || is_name && left.eq_ignore_ascii_case(&right)
}

const GLOB: [char; 3] = ['*', '?', '['];

/// Puts `*` in place of every wildcard.
fn widen(pattern: &str) -> String {
    let mut wide = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(at) = rest.find(GLOB) {
        wide.push_str(&rest[..at]);
        wide.push('*');
        // Up to the last `]`: more than the set, never less.
        let set = rest[at..].starts_with('[');
        let end = rest[at..].rfind(']').filter(|_| set).unwrap_or(0);
        rest = &rest[at + end + 1..];
    }
    wide.push_str(rest);
    wide
}

/// The names in the path of a file rule, without those that say nothing, such as `**`.
fn names(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|name| !matches!(name.trim_matches('*'), "" | "~" | "." | ".."))
        .collect()
}

/// Whether a name of a file rule could mean this file or folder. Case doesn't count on
/// every disk.
fn fits(name: &str, file: &str) -> bool {
    let name = widen(&fold_case(name).replace('\\', "*"));
    overlap(&name, &fold_case(file), 0)
}

/// A word and the parts of it that could be a file, as in `if=file`, `@file` and `-ffile`.
fn values(word: &str) -> impl Iterator<Item = &str> {
    let option = word.strip_prefix('-').filter(|it| !it.starts_with('-'));
    let attached = option.and_then(|option| option.get(1..));
    let parts = word.split(['=', '@', ':', ',']);
    let parts = attached.into_iter().chain(parts);
    std::iter::once(word).chain(parts.filter(move |part| !part.is_empty() && *part != word))
}

/// Whether a text exists that both patterns match. `*` stands for any text. Case doesn't
/// count in the first `name` bytes of `right`.
fn overlap(left: &str, right: &str, name: usize) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    // Which starts of `right` fit the start of `left` read so far.
    let mut fits = vec![false; right.len() + 1];
    fits[0] = true;
    let widen = |fits: &mut [bool]| {
        for at in 0..right.len() {
            fits[at + 1] |= fits[at] && right[at] == b'*';
        }
    };
    widen(&mut fits);
    for &c in left {
        if c == b'*' {
            let first = fits.iter().position(|fits| *fits).unwrap_or(fits.len());
            fits[first..].fill(true);
            continue;
        }
        let mut next = vec![false; fits.len()];
        for at in (0..right.len()).filter(|at| fits[*at]) {
            if right[at] == b'*' {
                next[at] = true;
            } else if same(c, right[at], at < name) {
                next[at + 1] = true;
            }
        }
        widen(&mut next);
        fits = next;
    }
    fits[right.len()]
}

impl Rules {
    /// Whether the answer depends on the folder that a line runs in.
    pub fn protects_files(&self) -> bool {
        !self.files.is_empty()
    }

    /// Like [`Self::check`], but without waiting for files that don't answer.
    pub async fn check_in_time(self: &Arc<Self>, script: &str, folder: Option<PathBuf>) -> Verdict {
        if !self.protects_files() || folder.is_none() {
            return self.check(script, folder.as_deref());
        }
        let (rules, line) = (Arc::clone(self), script.to_string());
        let verdict = in_time(FILES_LIMIT, move || rules.check(&line, folder.as_deref())).await;
        // Without the folder, this only compares the text.
        verdict.unwrap_or_else(|| self.check(script, None).max(Verdict::Unknown))
    }

    /// Compares a line that runs in `folder`, if that is known.
    pub fn check(&self, script: &str, folder: Option<&Path>) -> Verdict {
        if !self.known {
            return Verdict::Unknown;
        }
        let has_rules = !(self.deny.is_empty() && self.ask.is_empty() && self.files.is_empty());
        if !has_rules && !self.unclear {
            return Verdict::Clear;
        }
        let mut line = Line::default();
        line.read(script, 0);
        if line.commands.is_empty() {
            // `((x=1))` runs no command, but `Bash(*)` is about it too.
            line.commands.push(script.trim().to_string());
        }
        let doubt = self.unclear
            || line.is_unclear
            || self.may_name_file(&line)
            || self.may_expand_to_match(&line)
            || self.may_match_without_options(&line)
            || self.protects(folder)
            || folder.is_some_and(|folder| self.may_follow_link(&line, folder));
        let mut verdict = if doubt {
            Verdict::Unknown
        } else {
            Verdict::Clear
        };
        if self.whole_lines {
            line.commands.append(&mut line.redirected);
        }
        let is_alone = !doubt && !script.trim().contains(|c| "\n;&|()<>$`#!".contains(c));
        for command in &line.commands {
            if let Some(rule) = self.ask.iter().find(|rule| rule.matches(command)) {
                verdict = verdict.max(Verdict::Ask(rule.text.clone()));
            }
            for rule in self.deny.iter().filter(|rule| rule.matches(command)) {
                if !rule.comes_too_late(command, is_alone) {
                    return Verdict::Deny(rule.text.clone());
                }
                if !matches!(verdict, Verdict::Ask(_)) {
                    verdict = Verdict::Ask(rule.text.clone());
                }
            }
        }
        if self.whole_lines {
            let words: Vec<_> = script.split_whitespace().collect();
            let whole = words.join(" ");
            let is_about_all = |rule: &&Rule| {
                rule.matches(&whole) && !line.commands.iter().any(|it| rule.matches(it))
            };
            if let Some(rule) = self.deny.iter().find(is_about_all) {
                return Verdict::Deny(rule.text.clone());
            }
            if let Some(rule) = self.ask.iter().find(is_about_all) {
                verdict = verdict.max(Verdict::Ask(rule.text.clone()));
            }
        }
        verdict
    }

    /// Whether the line may use a file that a rule is about. The agent knows which
    /// arguments of which commands are files. Red only knows what looks like one.
    fn may_name_file(&self, line: &Line) -> bool {
        self.files.iter().any(|path| {
            let names = names(path);
            let any_name = names.iter().all(|name| name.contains(GLOB));
            line.arguments.iter().any(|word| {
                word.contains(['/', '.', '~', '*', '?', '['])
                    || any_name && (!word.starts_with('-') || word.contains('='))
                    || names.iter().any(|name| {
                        // The same accent can be written in two ways.
                        !name.is_ascii() && !word.is_ascii()
                            || values(word).any(|value| fits(name, value))
                    })
            })
        }) || self.protects_files() && line.changes_folder
    }

    /// Whether a word leads into a protected folder without saying so, as a link does.
    fn may_follow_link(&self, line: &Line, folder: &Path) -> bool {
        if !self.protects_files() {
            return false;
        }
        // The line can go to other folders first. Looking in many takes time.
        let mut folders = vec![folder.to_path_buf()];
        for target in &line.folders {
            if folders.len() > 8 {
                return true;
            }
            folders.push(folders[folders.len() - 1].join(target));
        }
        let mut words: Vec<_> = line.arguments.iter().flat_map(|it| values(it)).collect();
        words.sort_unstable();
        words.dedup();
        words.len() > 1000
            || folders.iter().any(|folder| {
                let mut paths = words.iter().map(|word| folder.join(word));
                paths.any(|path| path.exists() && self.protects(Some(&path)))
            })
    }

    fn may_expand_to_match(&self, line: &Line) -> bool {
        let globs: Vec<_> = line
            .commands
            .iter()
            .filter(|it| it.contains(GLOB))
            .collect();
        // Comparing many or long ones takes time.
        globs.len() > 100
            || globs.iter().any(|command| {
                command.len() > 1024
                    || self
                        .deny
                        .iter()
                        .chain(&self.ask)
                        .any(|rule| rule.may_match(command))
            })
    }

    /// Whether a rule would match if the command had no options before its subcommand, as
    /// in `git -C folder push`. Which of them take the next word is not known.
    fn may_match_without_options(&self, line: &Line) -> bool {
        let has_options = |command: &&String| {
            let second = command.split_whitespace().nth(1);
            second.is_some_and(|word| word.starts_with(['-', '+']))
        };
        let mut commands = line.commands.iter().filter(has_options).peekable();
        if commands.peek().is_none() {
            return false;
        }
        let rules = self.deny.iter().chain(&self.ask);
        let patterns: Vec<_> = rules
            .filter_map(|rule| {
                let (name, rest) = rule.pattern.split_once(' ')?;
                let rest = rest.strip_suffix(" *").unwrap_or(rest);
                (rest != "*").then(|| format!("{name} * {rest}"))
            })
            .flat_map(|pattern| [format!("{pattern} *"), pattern])
            .map(|pattern| Rule::new("", pattern))
            .collect();
        commands.any(|command| patterns.iter().any(|rule| rule.matches(command)))
    }

    /// Whether a rule covers the files in `folder`. A command there can use one without
    /// anything in the line that looks like a file.
    fn protects(&self, folder: Option<&Path>) -> bool {
        self.files.iter().any(|path| {
            let mut names = names(path);
            let last = path.rsplit('/').next().unwrap_or_default();
            // `~/secrets/**` and `~/secrets` both cover what is in there.
            if last.contains(GLOB) {
                names.retain(|name| *name != last);
                if names.is_empty() {
                    return false;
                }
            } else if folder.is_none() && names.len() == 1 {
                // `.env` is hardly a folder.
                return false;
            }
            let is_inside = |folder: &Path| {
                names.iter().all(|name| {
                    let mut parts = folder.components();
                    parts.any(|part| fits(name, &part.as_os_str().to_string_lossy()))
                })
            };
            folder.is_none_or(|folder| {
                is_inside(folder) || folder.canonicalize().is_ok_and(|real| is_inside(&real))
            })
        })
    }
}

/// Runs `work` on a thread of its own, which nothing waits for after `limit`, not even the end
/// of the editor.
async fn in_time<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (done, result) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("command rules".into())
        .spawn(move || {
            let _ = done.send(work());
        })
        .ok()?;
    tokio::time::timeout(limit, result).await.ok()?.ok()
}

/// A missing list is an empty one, and anything else is a form that Red doesn't know.
pub(crate) fn list(value: &Value) -> Option<&[Value]> {
    match value {
        Value::Null => Some(&[]),
        Value::Array(entries) => Some(entries),
        _ => None,
    }
}

/// A command that runs the one after it.
struct Wrapper {
    name: &'static str,
    /// Words of its own before that command.
    words: usize,
    /// Its short options that take the next word.
    options: &'static str,
    /// It may run something else than it seems, or it is a word of fish.
    is_unclear: bool,
}

const fn wrapper(name: &'static str, words: usize, options: &'static str) -> Wrapper {
    Wrapper {
        name,
        words,
        options,
        is_unclear: false,
    }
}

const fn unclear(name: &'static str, words: usize, options: &'static str) -> Wrapper {
    Wrapper {
        is_unclear: true,
        ..wrapper(name, words, options)
    }
}

const WRAPPERS: [Wrapper; 42] = [
    wrapper("timeout", 1, "sk"),
    wrapper("time", 0, "fo"),
    wrapper("nice", 0, "n"),
    wrapper("nohup", 0, ""),
    wrapper("stdbuf", 0, "ioe"),
    wrapper("command", 0, ""),
    wrapper("builtin", 0, ""),
    wrapper("noglob", 0, ""),
    wrapper("nocorrect", 0, ""),
    wrapper("xargs", 0, "adEILnPRsJS"),
    unclear("env", 0, "uCP"),
    unclear("sudo", 0, "CDghpRTUu"),
    unclear("doas", 0, "Cu"),
    unclear("exec", 0, "a"),
    unclear("coproc", 0, ""),
    unclear("watch", 0, "nq"),
    unclear("setsid", 0, ""),
    unclear("ionice", 0, "cnpPu"),
    unclear("flock", 1, "wEc"),
    unclear("parallel", 0, "jaSNnL"),
    unclear("strace", 0, "abeEIoOpPsSuUX"),
    unclear("ltrace", 0, "aADeFlnopsuwxX"),
    unclear("taskset", 1, "p"),
    unclear("chrt", 1, "pTPD"),
    unclear("nsenter", 0, "tSG"),
    unclear("unshare", 0, "SGRw"),
    unclear("pkexec", 0, ""),
    unclear("repeat", 1, ""),
    unclear("and", 0, ""),
    unclear("or", 0, ""),
    unclear("not", 0, ""),
    unclear("begin", 0, ""),
    // The parser takes these for names after a redirect, as in `<f if true; then`.
    unclear("if", 0, ""),
    unclear("then", 0, ""),
    unclear("elif", 0, ""),
    unclear("else", 0, ""),
    unclear("while", 0, ""),
    unclear("until", 0, ""),
    unclear("do", 0, ""),
    unclear("!", 0, ""),
    unclear("{", 0, ""),
    unclear("-", 0, ""),
];
/// These also run another command, or earlier ones again.
const RUNNERS: [&str; 13] = [
    "fc",
    "r",
    "su",
    "script",
    "dtruss",
    "busybox",
    "chroot",
    "caffeinate",
    "arch",
    "entr",
    "unbuffer",
    "hash",
    "at",
];
const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "dash", "ksh", "fish", "csh", "tcsh"];
/// Words before a command in a line that isn't valid Bash.
const KEYWORDS: [&str; 14] = [
    "if", "then", "elif", "else", "while", "until", "do", "and", "or", "not", "begin", "time", "!",
    "in",
];
/// Syntax that hides nothing about what runs. All else is a doubt.
const PLAIN: [&str; 18] = [
    "program",
    "list",
    "pipeline",
    "command",
    "command_name",
    "word",
    "number",
    "raw_string",
    "string",
    "string_content",
    "concatenation",
    "comment",
    "variable_assignment",
    "variable_name",
    "redirected_statement",
    "file_redirect",
    "file_descriptor",
    "declaration_command",
];
/// Limits for a line that is built to take long. Beyond them it is a doubt.
const MAX_DEPTH: usize = 8;
const MAX_TREE_DEPTH: usize = 200;
const MAX_VALUE_BYTES: usize = 1024;
/// All the work on a line, about as many bytes as Red reads and writes for it. A command
/// that runs another one is read again, so nested ones can multiply a short line.
const MAX_WORK: usize = 1024 * 1024;
const WORK_PER_NODE: usize = 8;
const WORK_PER_READ: usize = 64;

/// The commands of a line, wherever they are in it.
#[derive(Default)]
struct Line {
    /// Each command in every form that a rule can match: as written, without quotes, and
    /// without the wrappers and the folder in front of its name.
    commands: Vec<String>,
    /// Commands with their redirects, as in `git log > file`.
    redirected: Vec<String>,
    /// Words that could be files.
    arguments: Vec<String>,
    is_unclear: bool,
    /// It goes to a folder that it doesn't name, as `cd -` does.
    changes_folder: bool,
    /// Folders that it goes to by name.
    folders: Vec<String>,
    /// Variables that the line itself sets.
    variables: HashMap<String, String>,
    /// How much of `MAX_WORK` is used up.
    work: usize,
}

impl Line {
    /// Whether this much more work is within the limit. What runs inside a command gets only
    /// half of it, so that Red still sees the commands after it.
    fn spend(&mut self, work: usize, depth: usize) -> bool {
        let limit = if depth == 0 { MAX_WORK } else { MAX_WORK / 2 };
        let fits = self.work + work <= limit;
        if fits {
            self.work += work;
        } else {
            self.is_unclear = true;
        }
        fits
    }

    fn push(&mut self, command: &str, depth: usize) {
        if self.spend(command.len(), depth) {
            self.commands.push(command.to_string());
        }
    }

    fn read(&mut self, script: &str, depth: usize) {
        if !self.spend(script.len() + WORK_PER_READ, depth) {
            return;
        }
        let mut parser = Parser::new();
        let tree = parser
            .set_language(&tree_sitter_bash::LANGUAGE.into())
            .ok()
            .filter(|()| depth < MAX_DEPTH)
            .and_then(|()| parser.parse(script, None));
        let Some(tree) = tree else {
            self.is_unclear = true;
            return;
        };
        // A backslash at the end of a line can split a word, which the parser doesn't see.
        self.is_unclear |= script.match_indices("\\\n").any(|(at, end)| {
            let is_word = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
            is_word(script[..at].chars().next_back())
                && is_word(script[at + end.len()..].chars().next())
        });
        let root = tree.root_node();
        let is_deep = is_deep(root);
        if root.has_error() || is_deep {
            // Perhaps another shell's syntax. Look at every piece that could be a command.
            self.is_unclear = true;
            for piece in script.split([';', '|', '&', '\n', '(', ')', '{', '}', '<', '>', '$', '`'])
            {
                let piece = piece.replace(['"', '\'', '\\'], "");
                let words = piece
                    .split_whitespace()
                    .skip_while(|word| KEYWORDS.contains(word));
                self.add(&words.map(str::to_string).collect::<Vec<_>>(), depth);
            }
        }
        if !is_deep {
            self.walk(root, script, depth, &[]);
        }
        let blanks = blanks_before_comments(root, script);
        // fish takes the rest for a comment, too.
        self.is_unclear |= !blanks.is_empty();
        if let Some(script) = respell(script, &blanks, root.has_error()) {
            self.read(&script, depth + 1);
        }
    }

    /// `after` are the redirects behind a statement. The parser puts words that belong to its
    /// last command into them: in `ls && git >f push`, only `f` is the file.
    fn walk<'t>(&mut self, node: Node<'t>, script: &str, depth: usize, after: &[Node<'t>]) {
        if !self.spend(WORK_PER_NODE, depth) {
            return;
        }
        self.is_unclear |= node.is_named() && !PLAIN.contains(&node.kind());
        // `$"push"` is `push` to Bash. In `"x$"` the `$` is only itself.
        // Looking up the parent takes time in a deep tree.
        self.is_unclear |= node.kind() == "$"
            && script[node.end_byte()..].starts_with('"')
            && node.parent().is_none_or(|it| it.kind() != "string");
        // `X=1` and `> file` are no commands, but a rule can be about them.
        if matches!(node.kind(), "variable_assignment" | "variable_assignments")
            || node.kind() == "redirected_statement" && node.child_by_field_name("body").is_none()
        {
            self.push(&script[node.byte_range()], depth);
        }
        let mut cursor = node.walk();
        match node.kind() {
            "command" => {
                self.push(&script[node.byte_range()], depth);
                if let Some(name) = node.child_by_field_name("name") {
                    self.push(&script[name.start_byte()..node.end_byte()], depth);
                    let mut words = vec![self.word(name, script, depth)];
                    for argument in node.children_by_field_name("argument", &mut cursor) {
                        words.push(self.word(argument, script, depth));
                    }
                    self.add_with(words, after, script, depth);
                }
            }
            "redirected_statement" => {
                // In `a | b > file` the redirect stands around both, but it belongs to `b`.
                let mut last = node.child_by_field_name("body");
                while let Some(part) = last.filter(|part| part.kind() != "command") {
                    let count = part.named_child_count();
                    last = count
                        .checked_sub(1)
                        .and_then(|at| part.named_child(at as _));
                }
                if let Some(command) = last {
                    let name = command.child_by_field_name("name").unwrap_or(command);
                    for start in [command, name] {
                        let text = &script[start.start_byte()..node.end_byte()];
                        if self.spend(text.len(), depth) {
                            let words: Vec<_> = text.split_whitespace().collect();
                            self.redirected.push(words.join(" "));
                        }
                    }
                }
            }
            "declaration_command" | "unset_command" | "test_command" => {
                let words = script[node.byte_range()].split_whitespace();
                let words = words.map(str::to_string).collect();
                self.add_with(words, after, script, depth);
            }
            "variable_assignment" => {
                if let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) {
                    let value = self.word(value, script, depth);
                    let name = script[name.byte_range()].to_string();
                    if value.len() <= MAX_VALUE_BYTES {
                        self.variables.insert(name, value);
                    } else {
                        self.variables.remove(&name);
                    }
                }
            }
            "file_redirect" => {
                if let Some(file) = node.child_by_field_name("destination") {
                    let file = self.word(file, script, depth);
                    if file != "/dev/null" && file.parse::<u32>().is_err() {
                        // It is a file, whatever its name looks like.
                        self.arguments.push(format!("./{file}"));
                    }
                }
            }
            _ => {}
        }
        let mut redirects = Vec::new();
        let last = match node.kind() {
            "redirected_statement" => {
                redirects.extend(node.children_by_field_name("redirect", &mut node.walk()));
                node.child_by_field_name("body")
            }
            "list" | "pipeline" | "negated_command" => {
                let mut cursor = node.walk();
                let children = node.named_children(&mut cursor);
                children.filter(|it| it.kind() != "comment").last()
            }
            _ => None,
        };
        redirects.extend(after);
        // In `ls | X=1 >f git push`, the whole command is in there.
        let takes_words = [
            "command",
            "declaration_command",
            "unset_command",
            "test_command",
        ];
        if last.is_none() && !redirects.is_empty() && !takes_words.contains(&node.kind()) {
            self.add_with(Vec::new(), &redirects, script, depth);
        }
        for child in node.children(&mut node.walk()) {
            let is_last = last == Some(child);
            let after = if is_last { &redirects[..] } else { &[] };
            self.walk(child, script, depth, after);
        }
    }

    /// Adds a command with its words that are in the redirects behind it.
    fn add_with(&mut self, words: Vec<String>, after: &[Node], script: &str, depth: usize) {
        let mut all = words.clone();
        for redirect in after {
            self.words_in(*redirect, script, depth, false, &mut all);
        }
        self.add(&all, depth);
        // To zsh, the 12 in `12>f` is a word.
        let mut with_numbers = words;
        for redirect in after {
            self.words_in(*redirect, script, depth, true, &mut with_numbers);
        }
        if with_numbers != all {
            self.add(&with_numbers, depth);
        }
    }

    /// The words in a redirect that are no part of it.
    fn words_in(
        &mut self,
        redirect: Node,
        script: &str,
        depth: usize,
        numbers: bool,
        words: &mut Vec<String>,
    ) {
        let mut cursor = redirect.walk();
        // `>&-` has no file.
        let mut has_file = redirect
            .children(&mut cursor)
            .any(|it| matches!(it.kind(), "<&-" | ">&-"));
        let children: Vec<_> = redirect.children(&mut cursor).collect();
        for (at, child) in children.into_iter().enumerate() {
            match redirect.field_name_for_child(at as u32) {
                Some("descriptor") => {
                    let text = &script[child.byte_range()];
                    // `kill -9>f` has an option there.
                    if text.starts_with('-') || numbers && text.len() > 1 {
                        words.push(text.to_string());
                    }
                }
                Some("destination") if !has_file => has_file = true,
                Some("destination" | "argument") => words.push(self.word(child, script, depth)),
                Some("redirect") => self.words_in(child, script, depth, numbers, words),
                _ => {}
            }
        }
    }

    /// A word as the command gets it, as far as that can be told.
    fn word(&mut self, node: Node, script: &str, depth: usize) -> String {
        let word = self.expand(node, script, depth);
        if self.spend(word.len(), depth) {
            word
        } else {
            script[node.byte_range()].to_string()
        }
    }

    fn expand(&mut self, node: Node, script: &str, depth: usize) -> String {
        let text = &script[node.byte_range()];
        match node.kind() {
            "raw_string" => return text.trim_matches('\'').to_string(),
            "word" | "string_content" => {
                let mut characters = text.chars();
                let mut word = String::with_capacity(text.len());
                while let Some(c) = characters.next() {
                    match c {
                        '\\' => word.extend(characters.next().filter(|c| *c != '\n')),
                        _ => word.push(c),
                    }
                }
                return word;
            }
            "simple_expansion" | "expansion" => {
                let name = text.trim_start_matches(['$', '{']).trim_end_matches('}');
                return self
                    .variables
                    .get(name)
                    .map_or(text, String::as_str)
                    .to_string();
            }
            _ if node.child_count() == 0 => return text.to_string(),
            _ => {}
        }
        let mut word = String::new();
        let mut end = node.start_byte();
        for child in node.children(&mut node.walk()) {
            // Spaces inside quotes can belong to no node.
            word.push_str(&script[end..child.start_byte()]);
            if child.kind() != "\"" {
                word.push_str(&self.word(child, script, depth));
            }
            end = child.end_byte();
        }
        word
    }

    /// Adds a command and those that it runs in turn.
    fn add(&mut self, words: &[String], depth: usize) {
        let Some(name) = words.first() else {
            return;
        };
        let bytes = words.iter().map(|word| word.len() + 1).sum();
        if !self.spend(bytes, depth) {
            return;
        }
        let command = words.join(" ");
        self.push(&command, depth);
        let name = name.rsplit('/').next().unwrap_or(name);
        if name.len() < words[0].len() {
            self.push(&command[words[0].len() - name.len()..], depth);
        }
        // The shell's own `r` repeats a command, but `R` is a language.
        self.is_unclear |= RUNNERS.contains(&name) || !name.is_ascii();
        let name = fold_case(name);
        let name = name.as_str();
        self.is_unclear |= RUNNERS.contains(&name) && name != "r";
        // Another shell may expand these. Braces can also hide a whole word, and an
        // interactive shell replaces `!git` with an earlier command.
        self.is_unclear |= name.contains(['*', '?', '[', '{', '$', '`'])
            || name.starts_with(['=', '~', '^'])
            || words.iter().any(|word| {
                let recalls = |c: char| c.is_alphanumeric() || "!-?#$".contains(c);
                word.contains('{') && (word.contains(',') || word.contains(".."))
                    || word
                        .split('!')
                        .skip(1)
                        .any(|after| after.starts_with(recalls))
                    || word.contains("!!")
                    || word.starts_with("/dev/stdin")
                    || word.starts_with("/dev/fd/")
            });
        self.arguments.extend(words[1..].iter().cloned());

        if SHELLS.contains(&name) {
            // Without a script, or after an option, it can also run text or its input.
            if words.get(1).is_none_or(|word| word.starts_with(['-', '+'])) {
                self.is_unclear = true;
                for word in &words[1..] {
                    self.read(word, depth + 1);
                }
            }
            return;
        }
        if matches!(name, "cd" | "pushd" | "popd") {
            let mut names = words[1..].iter();
            match names.find(|word| !word.starts_with(['-', '+'])) {
                Some(folder) => self.folders.push(folder.clone()),
                None => self.changes_folder = true,
            }
        }
        if matches!(name, "eval" | "trap" | "alias") {
            self.is_unclear = true;
            self.read(&words[1..].join(" "), depth + 1);
            return;
        }
        if name == "find" {
            let runs = |word: &String| word.starts_with("-exec") || word.starts_with("-ok");
            for (at, _) in words.iter().enumerate().filter(|(_, word)| runs(word)) {
                self.is_unclear = true;
                self.add_next(&words[at + 1..], depth);
            }
            return;
        }
        let Some(wrapper) = WRAPPERS.iter().find(|wrapper| wrapper.name == name) else {
            return;
        };
        self.is_unclear |= wrapper.is_unclear;
        let mut own_words = wrapper.words;
        let mut is_value = false;
        for (at, word) in words.iter().enumerate().skip(1) {
            if !self.spend(1, depth) {
                return;
            }
            if std::mem::take(&mut is_value) {
                continue;
            }
            if let Some(option) = word.strip_prefix('-') {
                if name == "command" && matches!(option, "v" | "V") {
                    return;
                }
                if option.len() > 1 && option.starts_with('-') && !option.contains('=') {
                    // The next word may be its value or the command.
                    self.is_unclear = true;
                    own_words += 1;
                }
                // It puts its input in place of a word.
                self.is_unclear |= name == "xargs"
                    && (option.contains(['I', 'J', 'i']) || option.starts_with("-r"));
                // `-n 1` and `-rn 1`, but not `-n1`.
                let takes_value = option.find(|c| wrapper.options.contains(c));
                is_value = takes_value.is_some_and(|at| at + 1 == option.len());
                continue;
            }
            let assigns = word.split_once('=').is_some_and(|(name, _)| {
                name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
            if assigns {
                self.push(&words[at..].join(" "), depth);
                continue;
            }
            self.add_next(&words[at..], depth);
            if name == "xargs" && words.last().is_none_or(|word| word != "*") {
                // Its input adds words that Red doesn't know.
                let mut words = words[at..].to_vec();
                words.push("*".to_string());
                self.add_next(&words, depth);
            }
            if own_words == 0 {
                break;
            }
            own_words -= 1;
        }
    }

    fn add_next(&mut self, words: &[String], depth: usize) {
        if depth < MAX_DEPTH {
            self.add(words, depth + 1);
        } else {
            self.is_unclear = true;
        }
    }
}

/// Where an escaped space or tab stands in front of what the parser takes for a comment. It
/// skips that space, but to the shell the `#` is inside a word.
fn blanks_before_comments(root: Node, script: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let before = script[..node.start_byte()].strip_suffix([' ', '\t', '\u{b}', '\u{c}']);
        if let Some(before) = before.filter(|_| node.kind() == "comment") {
            let backslashes = before.len() - before.trim_end_matches('\\').len();
            if backslashes % 2 == 1 {
                found.push(before.len() - 1);
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return found;
            }
        }
    }
}

/// The script in a form that the parser reads as the shell does, if it needs one: with the
/// escaped spaces at `blanks` in quotes, and without the `{fd}` in `{fd}>file`, which newer
/// shells don't take for a word. It also trips over words behind `>&-`.
fn respell(script: &str, blanks: &[usize], has_error: bool) -> Option<String> {
    let mut edits: Vec<_> = blanks
        .iter()
        .map(|at| (*at..at + 2, format!("'{}'", &script[at + 1..at + 2])))
        .collect();
    for (at, _) in script.match_indices(['<', '>']) {
        let name = script[..at].strip_suffix('}');
        let name = name.and_then(|before| Some(&before[before.rfind('{')? + 1..]));
        let is_name = |it: &&str| {
            let mut letters = it.chars();
            letters.all(|c| c == '_' || c.is_ascii_alphanumeric()) && !it.is_empty()
        };
        if let Some(name) = name.filter(is_name) {
            edits.push((at - name.len() - 2..at, String::new()));
        }
        if has_error && script[at + 1..].starts_with("&-") {
            edits.push((at + 1..at + 3, "&1 ".to_string()));
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut new = String::with_capacity(script.len() + edits.len());
    let mut end = 0;
    for (range, text) in edits {
        new.push_str(&script[end..range.start]);
        new.push_str(&text);
        end = range.end;
    }
    new.push_str(&script[end..]);
    Some(new)
}

fn is_deep(root: Node) -> bool {
    let mut cursor = root.walk();
    let mut depth = 0;
    loop {
        if cursor.goto_first_child() {
            depth += 1;
            if depth > MAX_TREE_DEPTH {
                return true;
            }
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
            depth -= 1;
        }
    }
}

#[cfg(test)]
#[path = "command_rules_tests.rs"]
mod tests;
