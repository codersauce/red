//! Document filetype detection for Red. No parser, theme or Neovim process
//! is needed. The registry and tests are pinned by scripts/filetype/generate.py.
//! Rule behavior is based on Neovim v0.12.6 (see licenses/neovim.txt).

use std::{borrow::Cow, cell::Cell, collections::HashMap, sync::OnceLock};

use regex::Regex;
use ropey::RopeSlice;
use serde::Serialize;

macro_rules! re {
    ($expr:literal) => {{
        static REGEX: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($expr).expect($expr));
        &*REGEX
    }};
}

// Store the regex outside the generated static slices. Literal-only
// patterns need neither a heap allocation nor an initialized regex.
macro_rules! mixed {
    ($expr:literal, $required:literal) => {{
        static COMPILED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        Pattern::Regex($expr, $required, &COMPILED)
    }};
}

mod config;
mod contents;
mod context;
#[rustfmt::skip]
mod generated;
mod handlers;
mod modeline;

pub use config::{Callback, CallbackInput, Options, Preference, Rule};
pub use contents::{interpreter, versionless};
pub use context::{Environment, FileFacts, LocalFiles};
use generated::Handler;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    #[default]
    Unknown,
    Path,
    Filename,
    Pattern,
    Backup,
    Extension,
    Shebang,
    Contents,
    Fallback,
    Modeline,
    Configured,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dialect {
    #[default]
    None,
    Shell(&'static str),
    Assembly(String),
    Make(String),
    Modula2 {
        dialect: String,
        extension: String,
    },
    DocBook {
        format: &'static str,
        version: u8,
    },
    Fvwm(u8),
    MetaFun,
    PrintCap(&'static str),
    Xfree86(u8),
}

/// The filetype is independent of the availability of a syntax provider.
/// A syntax-only modeline can select a renderer without changing the type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Detection {
    pub filetype: Option<String>,
    pub origin: Origin,
    pub dialect: Dialect,
    pub syntax: Option<String>,
    pub fallback: bool,
    /// A background pass with full text or filesystem access is required.
    pub pending: bool,
}

impl Detection {
    pub fn new(id: &str, origin: Origin) -> Self {
        Self {
            filetype: Some(id.to_owned()),
            origin,
            fallback: origin == Origin::Fallback,
            ..Self::default()
        }
    }

    pub fn syntax_name(&self) -> Option<&str> {
        self.syntax.as_deref().or(self.filetype.as_deref())
    }
}

/// A prefix never stands in for a document's last line. Only Local may
/// inspect neighbouring files. Foreground is a bounded, I/O-free first pass.
#[derive(Clone, Copy)]
pub enum Input<'a> {
    Name,
    Prefix,
    Complete,
    Foreground,
    Background,
    Local(&'a dyn FileFacts),
}

#[derive(Clone, Default)]
pub struct Detector {
    pub environment: Environment,
    /// Preserve Red's support for env -u, -C and -- in addition to the
    /// switches understood by stock Neovim.
    pub extended_env: bool,
    config: config::Compiled,
    pub names: Associations,
    pub extensions: Associations,
    pub interpreters: Associations,
}

/// A nonempty user list replaces the previous selectors of that kind for
/// this language, without masking other languages or removing its provider.
#[derive(Clone, Default)]
pub struct Associations {
    defaults: HashMap<String, String>,
    values: HashMap<String, String>,
    replaced: std::collections::HashSet<String>,
}

impl Associations {
    /// Bundled and package selectors that fill gaps in the built-in tables.
    /// They preserve decisions like XML vs TypeScript for .ts files.
    pub fn add_default(&mut self, key: &str, language: &str) {
        self.defaults.insert(key.to_owned(), language.to_owned());
    }

    pub fn replace(&mut self, language: &str, keys: impl IntoIterator<Item = String>) {
        self.replaced.insert(language.to_owned());
        self.values.retain(|_, value| value != language);
        for key in keys {
            self.values.insert(key, language.to_owned());
        }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }
}

impl Detector {
    pub fn new(options: &Options) -> Result<Self, String> {
        Self::with_callbacks(options, |_| {
            Err("no filetype callback compiler registered".into())
        })
    }

    pub fn with_callbacks(
        options: &Options,
        compiler: fn(&str) -> Result<Callback, String>,
    ) -> Result<Self, String> {
        Ok(Self {
            config: config::Compiled::new(options, compiler)?,
            ..Self::default()
        })
    }

    pub fn detect(&self, name: Option<&str>, text: &str) -> Detection {
        self.resolve(name, text.into(), Input::Complete)
    }

    /// Resolve from the beginning of a document, preserving the spelling of
    /// symlinks. No need to flatten an editor rope or read a file again.
    pub fn resolve(&self, name: Option<&str>, text: RopeSlice<'_>, input: Input<'_>) -> Detection {
        self.resolve_with_aliases(name, text, input, |_| None)
    }

    /// A built-in rule can return a different ID from the language whose
    /// selectors were replaced. Consult the host only for that check and
    /// preserve the original filetype on successful matches.
    pub fn resolve_with_aliases<'a>(
        &self,
        name: Option<&str>,
        text: RopeSlice<'_>,
        input: Input<'_>,
        language_for: impl Fn(&str) -> Option<&'a str>,
    ) -> Detection {
        let doc = Document::new(text, input);
        let mut name = self.environment.normalize(name.unwrap_or_default());
        let mut retried = false;
        let mut result = loop {
            let absolute = self.environment.absolute(&name);
            let path = FileName {
                name: &name,
                absolute: &absolute,
                tail: name.rsplit('/').next().unwrap_or_default(),
            };
            let ctx = Context {
                detector: self,
                language_for: &|id| language_for(id),
                path,
                doc: &doc,
            };
            match ctx.select() {
                Selection::Retry(shorter) if shorter < name.len() => {
                    // Recursive detection receives the shortened absolute path.
                    let end = absolute.len() - (name.len() - shorter);
                    name = Cow::Owned(absolute[..end].to_owned());
                    retried = true;
                }
                Selection::Retry(_) => break Detection::default(),
                Selection::Done(answer) => break answer,
            }
        };
        if retried && result.filetype.is_some() {
            // A filename callback returns the type, not the inner weak flag.
            result.origin = Origin::Backup;
            result.fallback = false;
        }
        if !matches!(input, Input::Name) {
            modeline::apply(&doc, self.config.modelines, &mut result);
        }
        result.pending = doc.pending.get();
        result
    }
}

struct FileName<'a> {
    name: &'a str,
    absolute: &'a str,
    tail: &'a str,
}

struct Context<'a> {
    detector: &'a Detector,
    language_for: &'a dyn Fn(&str) -> Option<&'a str>,
    path: FileName<'a>,
    doc: &'a Document<'a>,
}

enum Selection {
    Done(Detection),
    Retry(usize),
}

#[derive(Clone, Copy)]
enum Action {
    Fixed(&'static str),
    Check(Handler),
    Or(&'static [Handler], &'static str),
    First(&'static Pattern, &'static str, Option<&'static str>),
    StripExtension,
    StripTildes,
}

enum Target {
    Path,
    Name,
    Under(&'static str),
}

enum Pattern {
    Equal(&'static str),
    Prefix(&'static str),
    Suffix(&'static str),
    Contains(&'static str),
    Regex(&'static str, &'static str, &'static OnceLock<Regex>),
}

impl Pattern {
    fn matches(&self, value: &str) -> bool {
        match self {
            Self::Equal(s) => value == *s,
            Self::Prefix(s) => value.starts_with(s),
            Self::Suffix(s) => value.ends_with(s),
            Self::Contains(s) => value.contains(s),
            Self::Regex(expr, literal, cell) => {
                value.contains(literal)
                    && cell
                        .get_or_init(|| Regex::new(expr).expect(expr))
                        .is_match(value)
            }
        }
    }
}

type PathGroup = (Pattern, &'static [(Target, Pattern, Action)]);

impl Context<'_> {
    fn allows(&self, selectors: &Associations, id: &str) -> bool {
        let replaced = &selectors.replaced;
        replaced.is_empty()
            || (!replaced.contains(id)
                && (self.language_for)(id).is_none_or(|language| !replaced.contains(language)))
    }

    fn default_for<'a>(&self, selectors: &'a Associations, key: &str) -> Option<&'a str> {
        selectors
            .defaults
            .get(key)
            .map(String::as_str)
            .filter(|id| self.allows(selectors, id))
    }

    fn select(&self) -> Selection {
        let config = &self.detector.config;
        let name = &self.path;
        let id = |s: &str| Selection::Done(Detection::new(s, Origin::Configured));
        let names = &self.detector.names;
        for (key, origin) in [(name.absolute, Origin::Path), (name.tail, Origin::Filename)] {
            if let Some(ft) = names.get(key) {
                return id(ft);
            }
            if let Some(action) = generated::filename(key)
                && let Some(result) = self.run(action, origin, names)
            {
                return result;
            }
            if let Some(id) = self.default_for(names, key) {
                return Selection::Done(Detection::new(id, origin));
            }
        }
        if let Some(answer) = config.rule(self, config::Stage::Early) {
            return Selection::Done(answer);
        }
        if let Some(result) = self.patterns(generated::EARLY, false) {
            return result;
        }
        if let Some((_, ext)) = name.tail.rsplit_once('.')
            && let Some(result) = self.extension(ext)
        {
            return result;
        }
        if let Some(answer) = config.rule(self, config::Stage::Late) {
            return Selection::Done(answer);
        }
        if let Some(result) = self.patterns(generated::LATE, true) {
            return result;
        }
        if matches!(self.doc.input, Input::Name) {
            return Selection::Done(Detection::default());
        }
        if let Some(result) = self.contents() {
            return Selection::Done(result);
        }
        if let Some(answer) = config.rule(self, config::Stage::Fallback) {
            return Selection::Done(answer);
        }
        if !config.ignore_custom(name.absolute)
            && (name.tail.ends_with(".conf") || self.doc.lines(5).any(|l| l.starts_with('#')))
        {
            return Selection::Done(Detection::new("conf", Origin::Fallback));
        }
        Selection::Done(Detection::default())
    }

    fn extension(&self, key: &str) -> Option<Selection> {
        let exts = &self.detector.extensions;
        let lower = key.to_ascii_lowercase();
        if let Some(custom) = exts.get(&lower) {
            return Some(Selection::Done(Detection::new(custom, Origin::Configured)));
        }
        if let Some(action) = generated::extension(key) {
            return self.run(action, Origin::Extension, exts);
        }
        self.default_for(exts, &lower)
            .map(|id| Selection::Done(Detection::new(id, Origin::Extension)))
    }

    fn patterns(&self, groups: &[PathGroup], late: bool) -> Option<Selection> {
        let name = &self.path;
        for (parent, rules) in groups {
            if !parent.matches(name.absolute)
                && !parent.matches(name.name)
                && !parent.matches(name.tail)
            {
                continue;
            }
            for (target, pattern, action) in *rules {
                let matched = match target {
                    Target::Name => pattern.matches(name.tail),
                    Target::Path => pattern.matches(name.absolute) || pattern.matches(name.name),
                    Target::Under(var) => {
                        self.detector
                            .environment
                            .variable(var)
                            .is_some_and(|value| {
                                [name.name, name.absolute].iter().any(|s| {
                                    s.strip_prefix(value).is_some_and(|s| pattern.matches(s))
                                })
                            })
                    }
                };
                if !matched {
                    continue;
                }
                // All late rules except the Git object check are starsetf rules.
                if late && !matches!(action, Action::Check(Handler::Git)) && self.ignored() {
                    continue;
                }
                if let Some(mut selected) = self.run(*action, Origin::Pattern, &self.detector.names)
                {
                    // starsetf returns only the type, dropping on_detect.
                    if late && let Selection::Done(found) = &mut selected {
                        found.dialect = Dialect::None;
                    }
                    return Some(selected);
                }
            }
        }
        None
    }

    fn run(&self, action: Action, origin: Origin, selectors: &Associations) -> Option<Selection> {
        let mut dialect = Dialect::None;
        let id = match action {
            Action::Fixed(id) => Cow::Borrowed(id),
            Action::Check(handler) => self.handle(handler, &mut dialect)?,
            Action::Or(handlers, fallback) => handlers
                .iter()
                .find_map(|&handler| self.handle(handler, &mut Dialect::None))
                .unwrap_or(Cow::Borrowed(fallback)),
            Action::First(test, yes, no) => Cow::Borrowed(if test.matches(&self.doc.first()) {
                yes
            } else {
                no?
            }),
            Action::StripExtension => {
                let offset = self.path.name.rfind('.')?;
                if offset == 0 || self.path.name[..offset].ends_with('/') {
                    return None;
                }
                return Some(Selection::Retry(offset));
            }
            Action::StripTildes => {
                let end = self.path.name.trim_end_matches('~').len();
                return (end > 0).then_some(Selection::Retry(end));
            }
        };
        if !self.allows(selectors, &id) {
            return None;
        }
        let mut result = Detection::new(&id, origin);
        result.dialect = dialect;
        Some(Selection::Done(result))
    }

    fn ignored(&self) -> bool {
        self.detector.config.ignored(self.path.absolute)
    }
}

/// A borrowed view with a line and byte budget for the synchronous pass.
/// A budget miss is retried with an immutable snapshot by the editor.
struct Document<'a> {
    text: RopeSlice<'a>,
    input: Input<'a>,
    pending: Cell<bool>,
    count: usize,
}

impl<'a> Document<'a> {
    fn new(text: RopeSlice<'a>, input: Input<'a>) -> Self {
        let count = text.len_lines();
        let terminal_break = count > 1 && text.line(count - 1).len_bytes() == 0;
        Self {
            text,
            input,
            pending: Cell::new(false),
            count: count - usize::from(terminal_break),
        }
    }

    fn line(&self, index: usize) -> Cow<'a, str> {
        if index >= self.count {
            return Cow::Borrowed("");
        }
        let mut line = self.text.line(index);
        if matches!(self.input, Input::Foreground) && line.len_bytes() > 8192 {
            self.pending.set(true);
            line = line.slice(..line.len_chars().min(2048));
        }
        while line.len_chars() > 0 && matches!(line.char(line.len_chars() - 1), '\n' | '\r') {
            line = line.slice(..line.len_chars() - 1);
        }
        line.into()
    }

    fn first(&self) -> Cow<'a, str> {
        self.line(0)
    }

    fn last(&self) -> Cow<'a, str> {
        if matches!(self.input, Input::Prefix | Input::Name) {
            return Cow::Borrowed("");
        }
        self.line(self.count - 1)
    }

    fn lines(&self, max: usize) -> impl Iterator<Item = Cow<'a, str>> + '_ {
        let mut count = max.min(self.count);
        if matches!(self.input, Input::Foreground) && count > 100 {
            count = 100;
        }
        (0..count)
            .map(|i| self.line(i))
            .chain(std::iter::from_fn(move || {
                if count < max.min(self.count) {
                    self.pending.set(true);
                }
                None
            }))
    }

    fn nonblank(&self) -> Cow<'a, str> {
        self.lines(usize::MAX)
            .find(|l| !l.trim().is_empty())
            .unwrap_or_default()
    }

    fn facts(&self) -> Option<&dyn FileFacts> {
        match self.input {
            Input::Local(facts) => Some(facts),
            Input::Foreground => {
                self.pending.set(true);
                None
            }
            _ => None,
        }
    }
}
