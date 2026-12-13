//! Read only literal filetype and syntax hints. No option evaluation,
//! expansion, shell commands, file access or plugin loading.
use super::{Detection, Document, Input, Origin, config::valid_id};

pub(super) fn apply(doc: &Document<'_>, limit: usize, result: &mut Detection) {
    let first = doc.count.min(limit);
    let last = if matches!(doc.input, Input::Prefix) {
        doc.count
    } else {
        doc.count.saturating_sub(limit).max(first)
    };
    for i in (0..first).chain(last..doc.count) {
        let line = doc.line(i);
        if !line.contains(':') {
            continue;
        }
        let Some(options) = options(&line) else {
            continue;
        };
        let mut disable = false;
        for item in options.split([' ', '\t', ':']) {
            if matches!(item, "noml" | "nomodeline") {
                disable = true;
            }
            let Some((key, value)) = item.split_once('=') else {
                continue;
            };
            if !valid_id(value) {
                continue;
            }
            match key {
                "ft" | "filetype" => *result = Detection::new(value, Origin::Modeline),
                "syn" | "syntax" => result.syntax = Some(value.to_owned()),
                _ => {}
            }
        }
        if disable {
            break;
        }
    }
}

fn options(line: &str) -> Option<&str> {
    if !line.contains("vi") && !line.contains("Vim") && !line.contains("ex:") {
        return None;
    }
    let marker = re!(r"(?:^|[ \t])(?P<name>vi|[vV]im|ex)(?:(?P<cmp>[<=>]?)(?P<v>[0-9]+))?:[ \t]*")
        .captures(line)?;
    let name = &marker["name"];
    if name == "ex" && line.starts_with("ex:") {
        return None;
    }
    if let Some(v) = marker.name("v") {
        // Neovim v0.12.6 reports v:version=801 for Vim compatibility.
        const VERSION: u32 = 801;
        let v = v.as_str().parse::<u32>().ok()?;
        if !matches!(name, "vim" | "Vim")
            || !match &marker["cmp"] {
                ">" => VERSION > v,
                "<" => VERSION < v,
                "=" => VERSION == v,
                _ => VERSION >= v,
            }
        {
            return None;
        }
    }
    let tail = &line[marker.get(0)?.end()..];
    let set = tail.strip_prefix("set ").or_else(|| {
        if name == "Vim" {
            None
        } else {
            tail.strip_prefix("se ")
        }
    });
    if let Some(rest) = set {
        let end = rest
            .match_indices(':')
            .find(|(i, _)| !rest[..*i].ends_with('\\'))?
            .0;
        Some(&rest[..end])
    } else {
        (name != "Vim").then_some(tail)
    }
}
