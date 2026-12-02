//! One declaration drives the palette, typed invocations and discovery.
use super::*;
use serde_json::{json, Value as Json};

#[derive(serde::Serialize)]
pub(super) struct Command {
    pub name: String,
    #[serde(flatten)]
    pub metadata: CommandMetadata,
    pub args: BTreeMap<String, String>,
    pub result: Option<String>,
    pub agent: bool,
    pub source: Option<String>,
    pub line: Option<usize>,
    #[serde(skip)]
    pub run: Function,
}

fn check_type(name: &str) -> Result<()> {
    ensure!(
        matches!(
            name.trim_end_matches('?'),
            "string" | "boolean" | "integer" | "number" | "object" | "array"
        ),
        "unknown argument type {name}"
    );
    Ok(())
}

fn matches_type(name: &str, value: &Json) -> bool {
    match name.trim_end_matches('?') {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64(),
        "number" => value.is_number(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        _ => false,
    }
}

impl Command {
    pub fn read(lua: &Lua, spec: Table) -> Result<Self> {
        let name: String = spec.get("name")?;
        ensure!(
            !name.is_empty() && name.len() < 128 && !name.chars().any(char::is_whitespace),
            "invalid command name {name:?}"
        );
        let run: Function = spec.get("run")?;
        let info = run.info();
        let source = info.source.map(|s| s.trim_start_matches('@').to_owned());
        let location = format!(
            "{}:{}: {name}",
            source.as_deref().unwrap_or("plugin"),
            info.line_defined.unwrap_or(1)
        );
        let rest = lua.create_table()?;
        for pair in spec.pairs::<String, Value>() {
            let (k, v) = pair?;
            if !matches!(k.as_str(), "name" | "run" | "args" | "result" | "agent") {
                rest.raw_set(k, v)?
            }
        }
        let mut metadata: CommandMetadata = lua
            .from_value(Value::Table(rest))
            .map_err(|e| anyhow::anyhow!("{location}: {e}"))?;
        let args: BTreeMap<String, String> = match spec.raw_get::<Value>("args")? {
            Value::Nil => BTreeMap::new(),
            v => lua.from_value(v)?,
        };
        ensure!(args.len() <= 32, "{location}: too many arguments");
        for (k, v) in &args {
            ensure!(
                !k.is_empty() && k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                "invalid argument name {k}"
            );
            check_type(v)?;
        }
        if !args.is_empty() {
            metadata.arguments = true;
        }
        super::super::validate_command_arguments(metadata.arguments, &metadata.completions)?;
        let result: Option<String> = spec.raw_get("result")?;
        if let Some(r) = &result {
            check_type(r)?;
        }
        let agent = matches!(spec.raw_get::<Value>("agent")?, Value::Boolean(true));
        ensure!(
            !agent || result.is_some(),
            "{location}: agent commands require a result type"
        );
        Ok(Self {
            name,
            run,
            metadata,
            args,
            result,
            agent,
            source,
            line: info.line_defined,
        })
    }

    pub fn arguments(&self, value: &Json) -> Result<Json> {
        let mut values = if let Some(raw) = value.as_str() {
            let mut map = serde_json::Map::new();
            for token in raw.split_whitespace() {
                let (k, v) = token
                    .split_once('=')
                    .with_context(|| format!("expected NAME=VALUE, got {token}"))?;
                let val = if self.args.get(k).is_some_and(|s| s.starts_with("string")) {
                    json!(v)
                } else {
                    serde_json::from_str(v).unwrap_or_else(|_| json!(v))
                };
                ensure!(
                    map.insert(k.into(), val).is_none(),
                    "duplicate argument {k}"
                );
            }
            map
        } else {
            value
                .as_object()
                .context("expected an argument object")?
                .clone()
        };
        let mut result = serde_json::Map::new();
        for (k, ty) in &self.args {
            let Some(v) = values.remove(k) else {
                ensure!(ty.ends_with('?'), "{} requires {k} ({ty})", self.name);
                continue;
            };
            ensure!(matches_type(ty, &v), "{}.{} requires {ty}", self.name, k);
            result.insert(k.clone(), v);
        }
        if let Some(extra) = values.keys().next() {
            bail!(
                "unknown argument {extra} for {}; accepted arguments: {}",
                self.name,
                self.args.keys().cloned().collect::<Vec<_>>().join(", ")
            );
        }
        Ok(Json::Object(result))
    }

    pub fn check_result(&self, value: &Json) -> Result<()> {
        if let Some(ty) = &self.result {
            ensure!(
                (value.is_null() && ty.ends_with('?')) || matches_type(ty, value),
                "{} must return {ty}",
                self.name
            );
        }
        Ok(())
    }
}
