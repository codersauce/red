use std::{cell::OnceCell, collections::BTreeMap, sync::Arc};

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{Context, Detection, Document, Origin};

/// Controls the filetype resolver, independently of installed grammars.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    pub modelines: usize,
    pub preferences: BTreeMap<String, Preference>,
    pub rules: Vec<Rule>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            modelines: 5,
            preferences: BTreeMap::new(),
            rules: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Preference {
    Flag(bool),
    Number(i64),
    Name(String),
}

/// A pattern containing a slash matches the path. Otherwise it matches the
/// basename. The optional contents check matches a bounded document prefix.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub filetype: String,
    pub pattern: String,
    #[serde(default)]
    pub contents: Option<String>,
    /// Optional trusted user callback. The host compiles the callback on
    /// configuration load and executes it only on a worker or in a utility.
    #[serde(default)]
    pub callback: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub fallback_only: bool,
}

pub struct CallbackInput<'a> {
    pub path: &'a str,
    pub prefix: &'a str,
    pub filetype: &'a str,
    pub captures: Vec<&'a str>,
}

pub type Callback = Arc<dyn Fn(CallbackInput<'_>) -> Option<String> + Send + Sync>;

#[derive(Clone)]
struct CompiledRule {
    pattern: Regex,
    path: bool,
    contents: Option<Regex>,
    callback: Option<Callback>,
    filetype: String,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Early,
    Late,
    Fallback,
}

#[derive(Clone)]
pub(super) struct Compiled {
    pub(super) modelines: usize,
    preferences: BTreeMap<String, Preference>,
    rules: Vec<CompiledRule>,
    ignore: Option<Regex>,
}

impl Default for Compiled {
    fn default() -> Self {
        Self {
            modelines: 5,
            preferences: BTreeMap::new(),
            rules: vec![],
            ignore: None,
        }
    }
}

pub(super) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

impl Compiled {
    pub(super) fn new(
        options: &Options,
        callback: fn(&str) -> Result<Callback, String>,
    ) -> Result<Self, String> {
        if options.modelines > 100 {
            return Err("filetypes.modelines must be between 0 and 100".to_string());
        }
        let compile = |pattern: &str| Regex::new(pattern).map_err(|e| e.to_string());
        let mut rules = Vec::new();
        let mut ordered: Vec<_> = options.rules.iter().collect();
        ordered.sort_by_key(|rule| std::cmp::Reverse(rule.priority));
        for rule in ordered {
            if !valid_id(&rule.filetype) {
                return Err(format!("invalid filetype {:?}", rule.filetype));
            }
            rules.push(CompiledRule {
                pattern: compile(&format!(r"\A(?:{})\z", rule.pattern))?,
                path: rule.pattern.contains('/'),
                contents: rule.contents.as_deref().map(compile).transpose()?,
                callback: rule.callback.as_deref().map(callback).transpose()?,
                filetype: rule.filetype.clone(),
                stage: if rule.fallback_only {
                    Stage::Fallback
                } else if rule.priority < 0 {
                    Stage::Late
                } else {
                    Stage::Early
                },
            });
        }

        let mut compiled = Self {
            modelines: options.modelines,
            preferences: options.preferences.clone(),
            rules,
            ignore: None,
        };
        compiled.ignore = compiled.name("ft_ignore_pat").map(compile).transpose()?;
        Ok(compiled)
    }

    pub(super) fn flag(&self, key: &str) -> bool {
        match self.preferences.get(key) {
            Some(Preference::Flag(v)) => *v,
            Some(Preference::Number(v)) => *v != 0,
            Some(Preference::Name(v)) => !v.is_empty(),
            None => false,
        }
    }

    pub(super) fn name(&self, key: &str) -> Option<&str> {
        match self.preferences.get(key) {
            Some(Preference::Name(v)) => Some(v.as_str()),
            _ => None,
        }
    }

    pub(super) fn depth(&self) -> usize {
        match self.preferences.get("haredoc_search_depth") {
            Some(Preference::Number(v)) => (*v).clamp(0, 32) as usize,
            _ => 1,
        }
    }

    pub(super) fn ignore_custom(&self, path: &str) -> bool {
        self.ignore.as_ref().is_some_and(|re| re.is_match(path))
    }

    pub(super) fn ignored(&self, path: &str) -> bool {
        self.ignore.as_ref().map_or_else(
            || re!(r"\.(?:Z|gz|bz2|zip|tgz)$").is_match(path),
            |re| re.is_match(path),
        )
    }

    pub(super) fn rule(&self, ctx: &Context<'_>, stage: Stage) -> Option<Detection> {
        let path = &ctx.path;
        let prefix = OnceCell::new();
        for rule in &self.rules {
            if rule.stage != stage {
                continue;
            }
            let name = if !rule.path {
                path.tail
            } else if rule.pattern.is_match(path.name) {
                path.name
            } else {
                path.absolute
            };
            if !rule.pattern.is_match(name) {
                continue;
            }
            if let Some(pattern) = &rule.contents
                && (matches!(ctx.doc.input, super::Input::Name)
                    || !pattern.is_match(prefix.get_or_init(|| ctx.doc.prefix())))
            {
                continue;
            }
            let Some(callback) = &rule.callback else {
                return Some(Detection::new(&rule.filetype, Origin::Configured));
            };
            match ctx.doc.input {
                super::Input::Foreground => {
                    ctx.doc.pending.set(true);
                    continue;
                }
                super::Input::Local(_) | super::Input::Background => {}
                _ => continue,
            }
            let Some(matches) = rule.pattern.captures(name) else {
                continue;
            };
            let captures = matches
                .iter()
                .skip(1)
                .take(16)
                .map(|m| m.map_or("", |m| m.as_str()))
                .collect();
            let input = CallbackInput {
                path: path.absolute,
                prefix: prefix.get_or_init(|| ctx.doc.prefix()),
                filetype: &rule.filetype,
                captures,
            };
            if let Some(id) = callback(input).filter(|id| valid_id(id)) {
                return Some(Detection::new(&id, Origin::Configured));
            }
        }
        None
    }
}

impl Document<'_> {
    fn prefix(&self) -> String {
        const LIMIT: usize = 16 * 1024;
        let mut prefix = String::new();
        for (i, line) in self.lines(100).enumerate() {
            if i > 0 {
                prefix.push('\n');
            }
            let end = line.floor_char_boundary(LIMIT - prefix.len());
            prefix.push_str(&line[..end]);
            if prefix.len() == LIMIT || end != line.len() {
                break;
            }
        }
        prefix
    }
}
