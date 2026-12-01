//! Named call edges within the current analysis revision.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

use super::{Document, Symbol, SymbolKind, Workspace};
use husk_ast::ItemKind;
use husk_semantic::SourceCall;

type Definition<'a> = (&'a Document, &'a Symbol);

/// All source sites where one declaration calls another.
pub struct CallEdge<'a> {
    pub caller: Definition<'a>,
    pub callee: Definition<'a>,
    pub ranges: Vec<Range<usize>>,
}

impl Workspace {
    pub fn callable_at(&self, path: &std::path::Path, byte: usize) -> Option<(&Document, &Symbol)> {
        let doc = self.document(path)?;
        if doc
            .calls
            .iter()
            .any(|s| s.callee.start <= byte && byte <= s.callee.end)
        {
            return self
                .call_edges()
                .into_iter()
                .find(|edge| {
                    edge.caller.0.path() == doc.path()
                        && edge.ranges.iter().any(|r| r.start <= byte && byte <= r.end)
                })
                .map(|edge| edge.callee);
        }
        let symbol = self.symbol_at(path, byte)?;
        if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
            self.definition(&symbol.id)
        } else {
            None
        }
    }

    /// Both hierarchy directions consume the same occurrences. Resolve
    /// unqualified names in their defining file before workspace lookup.
    pub fn call_edges(&self) -> Vec<CallEdge<'_>> {
        let mut names: HashMap<&str, Vec<Definition>> = HashMap::new();
        let mut roots = HashSet::from(["std"]);
        for doc in self
            .documents()
            .filter(|doc| !self.inactive.contains(doc.path()))
        {
            if let Some(head) = doc.module_path.first() {
                roots.insert(head.as_str());
            }
            for symbol in &doc.symbols {
                if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
                    names.entry(&symbol.name).or_default().push((doc, symbol));
                }
            }
        }
        roots.extend(self.external_modules.iter().map(|m| m.name.as_str()));
        let mut edges = BTreeMap::new();
        for doc in self.documents() {
            if doc.calls.is_empty() {
                continue;
            }
            let owners: HashMap<_, _> = doc
                .symbols
                .iter()
                .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
                .map(|s| (&s.span, s))
                .collect();
            let mut imports = HashMap::new();
            for item in &doc.syntax.items {
                if let ItemKind::Use { path, kind } = &item.kind
                    && doc.is_active(item.span.range.start)
                {
                    for (prefix, leaf) in kind.items(path) {
                        imports.insert(
                            leaf.name.as_str(),
                            prefix.iter().map(|i| i.name.clone()).collect::<Vec<_>>(),
                        );
                    }
                }
            }
            for site in &doc.calls {
                let Some(&caller) = owners.get(&site.owner) else {
                    continue;
                };
                let Some(name) = doc.text.get(site.callee.clone()) else {
                    continue;
                };
                let Some(candidates) = names.get(name) else {
                    continue;
                };
                let Some(callee) = resolve(doc, site, imports.get(name), &roots, candidates) else {
                    continue;
                };
                let key = (
                    doc.path(),
                    caller.span.start,
                    callee.0.path(),
                    callee.1.span.start,
                );
                edges
                    .entry(key)
                    .or_insert_with(|| CallEdge {
                        caller: (doc, caller),
                        callee,
                        ranges: Vec::new(),
                    })
                    .ranges
                    .push(site.callee.clone());
            }
        }
        edges.into_values().collect()
    }
}

fn resolve<'a>(
    doc: &Document,
    site: &SourceCall,
    import: Option<&Vec<String>>,
    roots: &HashSet<&str>,
    candidates: &[Definition<'a>],
) -> Option<Definition<'a>> {
    let key = (site.callee.start, site.callee.end);
    if doc.semantic.name_resolution.contains_key(&key) {
        return None;
    }
    if let Some(def) = &site.definition
        && let Some(path) = def.file.as_deref()
    {
        return candidates.iter().copied().find(|(file, symbol)| {
            file.path().to_string_lossy() == path && symbol.span == def.range
        });
    }
    let prefix = if site.prefix.is_empty() {
        import.map(Vec::as_slice)
    } else {
        Some(site.prefix.as_slice())
    };
    let module = prefix.map(|path| {
        husk_ast::resolve_module_path(path.iter().map(String::as_str), doc.module_path(), |head| {
            !roots.contains(head)
        })
    });
    let receiver = site.receiver.as_ref().and_then(|r| {
        doc.semantic
            .type_resolution
            .get(&(r.start, r.end))
            .map(String::as_str)
            .or_else(|| doc.text.get(r.clone()))
    });
    if receiver.is_none()
        && let Some(path) = &module
    {
        let matches = |file: &Document, symbol: &Symbol| {
            symbol.container.is_none() && file.module_path() == path
        };
        if let Some(exact) = unique_candidate(candidates, matches) {
            return Some(exact);
        }
        // Dependency stubs expose interface functions under the module binding.
        if let Some(root) = path.first()
            && let Some(external) = unique_candidate(candidates, |doc, symbol| {
                doc.generated && symbol.container.as_ref() == Some(root)
            })
        {
            return Some(external);
        }
    }
    let matches = |symbol: &Symbol| {
        if let Some(ty) = receiver {
            symbol.container.as_deref() == Some(ty)
        } else if let Some(name) = prefix.and_then(|s| s.last()) {
            symbol.container.as_ref() == Some(name)
        } else {
            symbol.kind == SymbolKind::Function && symbol.container.is_none()
        }
    };
    unique_candidate(candidates, |file, symbol| {
        file.path() == doc.path() && matches(symbol)
    })
    .or_else(|| unique_candidate(candidates, |_, symbol| matches(symbol)))
}

fn unique_candidate<'a>(
    candidates: &[Definition<'a>],
    test: impl Fn(&Document, &Symbol) -> bool,
) -> Option<Definition<'a>> {
    let mut found = candidates
        .iter()
        .copied()
        .filter(|(doc, sym)| test(doc, sym));
    let candidate = found.next()?;
    found.next().is_none().then_some(candidate)
}
