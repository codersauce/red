//! Check statically identifiable calls in a draft without executing handlers.
//! Lua itself checks syntax. LuaLS can additionally follow inferred types.
use super::{catalog, Plugin};
use anyhow::{ensure, Context, Result};
use tree_sitter::Node;

fn check_call(node: Node<'_>, source: &str) -> Result<()> {
    let Some(name) = node.child_by_field_name("name") else {
        return Ok(());
    };
    let text = name.utf8_text(source.as_bytes())?;
    let Some(symbol) = text
        .strip_prefix("ctx.")
        .or_else(|| text.strip_prefix("red."))
    else {
        return Ok(());
    };
    if !symbol
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
        || ["state.", "util.", "tree.", "diff."]
            .iter()
            .any(|p| symbol.starts_with(p))
    {
        return Ok(());
    }
    let spec = catalog::lookup(symbol)?;
    let Some(args) = node.child_by_field_name("arguments") else {
        return Ok(());
    };
    let mut cursor = args.walk();
    let args = args
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
        .collect::<Vec<_>>();
    if args
        .last()
        .is_some_and(|n| matches!(n.kind(), "vararg_expression" | "function_call"))
        || matches!(symbol, "configure" | "log")
    {
        return Ok(());
    }
    let expected = spec.params.iter().filter(|p| !p.optional).count();
    let max = spec.params.len() + usize::from(spec.callback);
    ensure!(
        (expected..=max).contains(&args.len()),
        "expected {}, found {} arguments",
        spec.signature(),
        args.len()
    );
    for (arg, p) in args.iter().zip(&spec.params) {
        let ty = match arg.kind() {
            "true" | "false" => "boolean",
            "number" => "number",
            "string" => "string",
            "table_constructor" => "table",
            _ => continue,
        };
        let expected = match p.ty.as_str() {
            "integer" => "number",
            t @ ("string" | "boolean" | "number") => t,
            "any" | "T" => continue,
            _ => "table",
        };
        ensure!(
            ty == expected,
            "{symbol} expects {} for {}, got {ty}",
            p.ty,
            p.name
        );
    }
    Ok(())
}

fn validate(file: &str, source: &str) -> Result<()> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_lua::LANGUAGE.into())?;
    let tree = parser.parse(source, None).context("cannot parse source")?;
    let mut cursor = tree.walk();
    loop {
        let n = cursor.node();
        if n.kind() == "function_call" {
            let pos = n.start_position();
            check_call(n, source)
                .with_context(|| format!("{file}:{}:{}", pos.row + 1, pos.column + 1))?;
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(());
            }
        }
    }
}

impl Plugin {
    pub(crate) fn validate_sources(&self) -> Result<()> {
        for (file, source) in self.sources.sources.lock().unwrap().iter() {
            validate(file, source)?;
        }
        Ok(())
    }
}
