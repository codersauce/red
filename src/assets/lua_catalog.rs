//! The installed binary is the authority for Lua discovery and editor types.
use crate::plugin_contract::host_api::{signature_parameters, HostCall, HOST_API};
use anyhow::{Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, path::PathBuf};

#[derive(Clone, Serialize)]
pub struct Parameter {
    pub name: String,
    pub ty: String,
    pub optional: bool,
}

#[derive(Clone, Serialize)]
pub struct Symbol {
    pub symbol: String,
    pub host: Option<String>,
    pub introduced: String,
    pub phase: &'static str,
    pub suspends: bool,
    pub callback: bool,
    pub permission: Option<&'static str>,
    pub params: Vec<Parameter>,
    pub returns: String,
    pub description: String,
    pub recipe: Option<&'static str>,
}

fn lua_type(ty: &str) -> String {
    if let Some(t) = ty.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return format!("{}[]", lua_type(t));
    }
    match ty {
        "String" => "string",
        "bool" => "boolean",
        "i32" | "i64" => "integer",
        "Json" => "any",
        "PickerItem" => "RedPickerItem",
        "PickerHandlers" => "RedPickerHandlers",
        "ComposerHandlers" => "RedComposerHandlers",
        "ProcessOptions" => "RedProcessOptions",
        _ => "table",
    }
    .into()
}

fn result_type(call: &HostCall) -> &'static str {
    match call.name.as_str() {
        "GetEditorInfo" => "RedEditorInfo",
        "DocumentSnapshot" => "RedSnapshotResult",
        "DocumentApply" => "RedTransaction",
        "OpenReadonlySplit" => "RedPreviewResult",
        "OpenThemeBrowser" | "OpenPicker" | "OpenInput" | "OpenConfirm" | "OpenComposer"
        | "MonotonicTime" => "integer",
        "SetTimeout" | "SpawnProcess" => "string",
        _ if call.kind == "request" => "table",
        _ => "nil",
    }
}

fn recipe(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "ui.pick" | "buffers.open" | "buffers.list" => "picker",
        "documents.apply" | "documents.undo" | "documents.snapshot" => "edit",
        "tasks.latest" | "agent.generate_commit_message" | "ui.input" => "model",
        "time.debounce" | "on" => "debounce",
        "snapshot.info" => "agent",
        "process.spawn" | "process.stream" => "process",
        "command" | "ui.message" => "command",
        _ => return None,
    })
}

impl Symbol {
    pub fn signature(&self) -> String {
        let args = self
            .params
            .iter()
            .map(|p| format!("{}{}: {}", p.name, if p.optional { "?" } else { "" }, p.ty))
            .collect::<Vec<_>>()
            .join(", ");
        let ret = if self.suspends {
            format!("{}?, RedError?", self.returns)
        } else {
            self.returns.clone()
        };
        format!("{}({args}) -> {ret}", self.symbol)
    }
}

fn call_symbol(c: &HostCall) -> Symbol {
    let params = signature_parameters(&c.signature)
        .into_iter()
        .filter(|(name, _, _)| *name != "callback")
        .map(|(n, t, optional)| Parameter {
            name: n.to_string(),
            ty: match (c.name.as_str(), n) {
                ("OpenReadonlySplit", "preview") => "RedPreview".into(),
                ("DocumentApply", "options") => "RedApply".into(),
                ("DocumentUndo", "options") => "RedUndo".into(),
                _ => lua_type(t),
            },
            optional,
        })
        .collect();
    let permission = match c.name.as_str() {
        "SpawnProcess" | "KillProcess" => Some("plugin_permissions.<id>.process"),
        "CompanionCall" => Some("declared package companion"),
        _ => None,
    };
    Symbol {
        symbol: c.lua.clone(),
        host: Some(c.name.clone()),
        introduced: c.introduced.clone(),
        phase: "handler",
        suspends: c.kind == "request",
        callback: c.kind == "request",
        permission,
        params,
        returns: result_type(c).into(),
        description: c.description.clone(),
        recipe: recipe(&c.lua),
    }
}

fn make_catalog() -> Vec<Symbol> {
    let mut all = HOST_API.calls.iter().map(call_symbol).collect::<Vec<_>>();
    for h in &HOST_API.lua_helpers {
        let params = h
            .params
            .split(',')
            .filter_map(|s| s.trim().split_once(':'))
            .map(|(name, ty)| Parameter {
                name: name.trim_end_matches('?').into(),
                ty: ty.into(),
                optional: name.ends_with('?'),
            })
            .collect();
        all.push(Symbol {
            symbol: h.name.clone(),
            host: None,
            introduced: "0.23.0".into(),
            phase: if h.phase == "await" {
                "handler"
            } else {
                &h.phase
            },
            suspends: h.phase == "await",
            callback: false,
            permission: (h.name == "process.stream").then_some("plugin_permissions.<id>.process"),
            params,
            returns: h.returns.clone(),
            description: h.description.clone(),
            recipe: recipe(&h.name),
        });
    }
    all.sort_by(|l, r| l.symbol.cmp(&r.symbol));
    all
}

pub fn catalog() -> &'static [Symbol] {
    static SYMBOLS: std::sync::OnceLock<Vec<Symbol>> = std::sync::OnceLock::new();
    SYMBOLS.get_or_init(make_catalog)
}

fn normalize(s: &str) -> &str {
    s.strip_prefix("red.")
        .or_else(|| s.strip_prefix("ctx."))
        .unwrap_or(s)
}

pub fn lookup(name: &str) -> Result<&'static Symbol> {
    let s = normalize(name);
    catalog()
        .iter()
        .find(|c| c.symbol == s || c.host.as_deref() == Some(s))
        .with_context(|| format!("unknown Lua API {s}. {}", suggestion(s)))
}

pub(crate) fn suggestion(name: &str) -> String {
    let distance = |other: &str| {
        let mut costs = (0..=other.len()).collect::<Vec<_>>();
        for (i, b) in name.bytes().take(64).enumerate() {
            let mut previous = costs[0];
            costs[0] = i + 1;
            for (j, c) in other.bytes().enumerate() {
                let old = costs[j + 1];
                costs[j + 1] = (previous + usize::from(c != b))
                    .min(old + 1)
                    .min(costs[j] + 1);
                previous = old;
            }
        }
        *costs.last().unwrap()
    };
    let best = catalog()
        .iter()
        .min_by_key(|c| distance(&c.symbol))
        .unwrap();
    format!("Try red plugin api describe {}", best.symbol)
}

pub fn search(q: &str) -> Vec<&'static Symbol> {
    let q = normalize(q).to_lowercase();
    let mut hits = catalog()
        .iter()
        .filter_map(|s| {
            let names = format!("{} {}", s.symbol, s.host.as_deref().unwrap_or("")).to_lowercase();
            let body = format!("{} {}", s.description, s.recipe.unwrap_or("")).to_lowercase();
            let score = q
                .split_whitespace()
                .map(|word| {
                    if names.contains(word) {
                        4
                    } else {
                        usize::from(body.contains(word))
                    }
                })
                .sum::<usize>();
            (score > 0).then_some((score, s))
        })
        .collect::<Vec<_>>();
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    hits.into_iter().take(12).map(|(_, s)| s).collect()
}

fn class(ns: &str) -> String {
    if ns == "red" {
        return "Red".to_owned();
    }
    let mut chars = ns.chars();
    format!(
        "Red{}{}Api",
        chars.next().unwrap().to_ascii_uppercase(),
        chars.as_str()
    )
}

pub fn events(query: &str) -> serde_json::Value {
    let query = query.to_lowercase();
    serde_json::json!(HOST_API
        .events
        .iter()
        .filter(|(name, _)| name.contains(&query))
        .collect::<BTreeMap<_, _>>())
}

pub fn describe_event(event: &str) -> Option<serde_json::Value> {
    let fields = HOST_API.events.get(event)?;
    Some(
        serde_json::json!({"event":event,"fields":fields,"phase":"handler","registration":"red.on(event, function(ctx, payload) ... end)"}),
    )
}

fn event_type(name: &str) -> String {
    if name == "editor:resize" {
        return "integer[]".to_owned();
    }
    let mut result = "RedEvent".to_string();
    for word in name.split(|c: char| !c.is_alphanumeric()) {
        if let Some(c) = word.chars().next() {
            result.push(c.to_ascii_uppercase());
            result.push_str(&word[1..]);
        }
    }
    result
}

pub fn declarations() -> String {
    let mut groups = BTreeMap::<&str, Vec<(&Symbol, &str)>>::new();
    for s in catalog() {
        let (ns, f) = s.symbol.split_once('.').unwrap_or(("red", &s.symbol));
        groups.entry(ns).or_default().push((s, f));
    }
    let mut out = include_str!("../plugin/lua/types.lua").to_string();
    for (name, fields) in &HOST_API.events {
        if name == "editor:resize" {
            continue;
        }
        writeln!(out, "\n---@class {}", event_type(name)).unwrap();
        for (k, v) in fields {
            writeln!(out, "---@field {k} {v}").unwrap();
        }
        out.push_str("---@field [string] any\n");
    }
    for (ns, symbols) in &groups {
        writeln!(out, "\n---@class {}", class(ns)).unwrap();
        if *ns == "red" {
            for key in groups.keys().filter(|s| **s != "red") {
                writeln!(out, "---@field {key} {}", class(key)).unwrap();
            }
            out.push_str("---@field state table\n---@field host_version string\n");
        } else if *ns == "json" {
            out.push_str("---@field null userdata\n");
        }
        writeln!(out, "local {ns} = {{}}").unwrap();
        for (s, f) in symbols {
            writeln!(out, "\n---{}", s.description).unwrap();
            if s.suspends {
                out.push_str("---Suspends the current task while Red handles input.\n");
            }
            if s.symbol == "ui.pick" {
                out.push_str("---@generic T\n");
            }
            if s.callback {
                let mut params = s
                    .params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, p.ty))
                    .collect::<Vec<_>>();
                params.push(format!("done: fun(value: {}, id: integer)", s.returns));
                writeln!(out, "---@overload fun({}): integer", params.join(", ")).unwrap();
            }
            if s.symbol == "on" {
                for name in HOST_API.events.keys().filter(|n| !n.contains("<id>")) {
                    writeln!(
                        out,
                        "---@overload fun(event: {name:?}, handler: fun(ctx: Red,event: {}))",
                        event_type(name)
                    )
                    .unwrap();
                }
            }
            if s.symbol == "configure" {
                out.push_str("---@overload fun(handler: RedHandler)\n");
            }
            for p in &s.params {
                writeln!(
                    out,
                    "---@param {}{} {}",
                    p.name,
                    if p.optional { "?" } else { "" },
                    p.ty
                )
                .unwrap();
            }
            if s.returns != "nil" {
                writeln!(
                    out,
                    "---@return {}{}",
                    s.returns,
                    if s.suspends { "?" } else { "" }
                )
                .unwrap();
            }
            if s.suspends {
                out.push_str("---@return RedError? err\n");
            }
            let params = s
                .params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(out, "function {ns}.{f}({params}) end").unwrap();
        }
    }
    out.push_str("\nreturn red\n");
    out
}

/// Content addressing prevents another Red installation from silently replacing
/// the declarations used by this binary.
pub fn sdk_path() -> Result<PathBuf> {
    let src = declarations();
    let digest = format!("{:x}", Sha256::digest(src.as_bytes()));
    let path = super::config_dir().join("sdk/lua").join(&digest[..16]);
    std::fs::create_dir_all(&path)?;
    husk_package::publication::write_generated_file(&path.join("red.lua"), src.as_bytes())?;
    Ok(path)
}
