//! Source dependencies between top-level library modules, including platform branches.
//!
//! Follow module declarations and collect explicit crate-root paths in imports, types,
//! expressions and macro inputs. Fold nested modules into their owning subsystem.
//! Cargo and rustc still perform name resolution and type checking.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use proc_macro2::{TokenStream, TokenTree};
use syn::{
    punctuated::Punctuated,
    visit::{self, Visit},
    Attribute, Expr, ItemMod, Lit, Meta, Token, UseTree,
};

use super::Graph;

#[derive(Default)]
struct Inventory {
    graph: Graph,
    root_exports: BTreeMap<String, String>,
}

impl Inventory {
    fn finish(self) -> Graph {
        self.graph
            .iter()
            .map(|(owner, symbols)| {
                let edges = symbols
                    .iter()
                    .map(|symbol| self.root_exports.get(symbol).unwrap_or(symbol))
                    .filter(|&target| target != owner && self.graph.contains_key(target))
                    .cloned()
                    .collect();
                (owner.clone(), edges)
            })
            .collect()
    }
}

struct Module<'a> {
    inventory: &'a mut Inventory,
    owner: String,
    depth: usize,
    /// Directory where a conventional out-of-line child would live.
    dir: PathBuf,
    /// Base for a literal path attribute.
    path_base: PathBuf,
}

impl<'a> Module<'a> {
    fn root(inventory: &'a mut Inventory, dir: &Path) -> Self {
        Self {
            inventory,
            owner: String::new(),
            depth: 0,
            dir: dir.into(),
            path_base: dir.into(),
        }
    }

    fn read(&mut self, file: &Path) {
        let source =
            std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let parsed = syn::parse_file(&source).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        if !test_only(&parsed.attrs) {
            self.visit_file(&parsed);
        }
    }

    fn record(&mut self, path: &[String], alias: Option<String>) {
        let offset = match path.first().map(String::as_str) {
            Some("crate") => 1,
            Some("self") if self.depth == 0 => 1,
            Some("super") if path.iter().take_while(|s| *s == "super").count() == self.depth => {
                self.depth
            }
            _ if self.depth == 0 => 0,
            _ => return,
        };
        let Some(target) = path.get(offset) else {
            return;
        };
        if self.depth == 0 {
            if let Some(name) = alias {
                self.inventory.root_exports.insert(name, target.clone());
            }
        } else {
            self.inventory
                .graph
                .get_mut(&self.owner)
                .unwrap()
                .insert(target.clone());
        }
    }

    fn imports(&mut self, path: &mut Vec<String>, tree: &UseTree) {
        match tree {
            UseTree::Group(group) => {
                for item in &group.items {
                    self.imports(path, item);
                }
            }
            UseTree::Path(part) => {
                path.push(part.ident.to_string());
                self.imports(path, &part.tree);
                path.pop();
            }
            UseTree::Name(name) => {
                path.push(name.ident.to_string());
                self.record(path, Some(name.ident.to_string()));
                path.pop();
            }
            UseTree::Rename(rename) => {
                path.push(rename.ident.to_string());
                self.record(path, Some(rename.rename.to_string()));
                path.pop();
            }
            UseTree::Glob(_) => self.record(path, None),
        }
    }

    fn check_mutation(&self, name: &syn::Ident) {
        if name == "replace_range_raw" || name == "replace_char_range_raw" {
            assert_eq!(
                self.owner, "buffer",
                "{} calls {name} outside the document mutation boundary",
                self.owner
            );
        }
    }

    fn macro_paths(&mut self, stream: TokenStream) {
        let mut tokens = stream.into_iter().peekable();
        while let Some(token) = tokens.next() {
            match token {
                TokenTree::Group(group) => self.macro_paths(group.stream()),
                TokenTree::Ident(id) => {
                    self.check_mutation(&id);
                    if id != "crate" && id != "super" {
                        continue;
                    }
                    let mut path = vec![id.to_string()];
                    let colon = |t: &TokenTree| matches!(t,TokenTree::Punct(p) if p.as_char()==':');
                    while tokens.next_if(colon).is_some() && tokens.next_if(colon).is_some() {
                        let Some(TokenTree::Ident(id)) = tokens.peek() else {
                            break;
                        };
                        self.check_mutation(id);
                        path.push(id.to_string());
                        tokens.next();
                    }
                    self.record(&path, None);
                }
                _ => {}
            }
        }
    }
}

fn requires_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let args = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .unwrap();
            if list.path.is_ident("all") {
                args.iter().any(requires_test)
            } else {
                args.iter().all(requires_test)
            }
        }
        _ => false,
    }
}

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("cfg") {
            requires_test(&attr.parse_args().unwrap())
        } else {
            attr.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "test")
        }
    })
}

fn explicit_file(attrs: &[Attribute]) -> Option<PathBuf> {
    attrs.iter().find_map(|a| {
        if !a.path().is_ident("path") {
            return None;
        }
        let Expr::Lit(expr) = &a.meta.require_name_value().unwrap().value else {
            panic!("expected literal module path")
        };
        let Lit::Str(s) = &expr.lit else {
            panic!("expected string module path")
        };
        Some(PathBuf::from(s.value()))
    })
}

macro_rules! production {
    ($($method:ident: $node:ident),* $(,)?) => {
        $(fn $method(&mut self, item: &'ast syn::$node) {
            if !test_only(&item.attrs) {visit::$method(self, item);}
        })*
    };
}

impl<'ast> Visit<'ast> for Module<'_> {
    production! {
        visit_item_fn: ItemFn, visit_item_impl: ItemImpl, visit_impl_item_fn: ImplItemFn,
        visit_item_const: ItemConst, visit_item_static: ItemStatic, visit_item_struct: ItemStruct,
        visit_item_type: ItemType, visit_item_enum: ItemEnum, visit_item_trait: ItemTrait,
        visit_field: Field, visit_variant: Variant, visit_arm: Arm, visit_local: Local,
        visit_expr_block: ExprBlock, visit_stmt_macro: StmtMacro,
        visit_expr_call: ExprCall, visit_field_value: FieldValue, visit_expr_macro: ExprMacro,
    }

    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        if test_only(&item.attrs) {
            return;
        }
        let name = item.ident.to_string();
        let owner = if self.depth == 0 {
            name.clone()
        } else {
            self.owner.clone()
        };
        self.inventory.graph.entry(owner.clone()).or_default();
        let explicit = explicit_file(&item.attrs).map(|path| self.path_base.join(path));
        let dir = self.dir.join(name);
        let mut child = Module {
            owner,
            depth: self.depth + 1,
            dir: dir.clone(),
            path_base: dir.clone(),
            inventory: self.inventory,
        };
        if let Some((_, items)) = &item.content {
            if let Some(path) = explicit {
                child.path_base = path.clone();
                child.dir = path;
            }
            for item in items {
                child.visit_item(item);
            }
        } else {
            let file = if let Some(path) = explicit {
                child.dir = path.parent().unwrap().into();
                path
            } else if dir.with_extension("rs").is_file() {
                dir.with_extension("rs")
            } else {
                dir.join("mod.rs")
            };
            child.path_base = file.parent().unwrap().into();
            child.read(&file);
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if !test_only(&item.attrs) {
            self.imports(&mut Vec::new(), &item.tree);
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(segment) = path.segments.last() {
            self.check_mutation(&segment.ident);
        }
        if path
            .segments
            .first()
            .is_some_and(|s| s.ident == "crate" || s.ident == "super")
        {
            let segments = path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>();
            self.record(&segments, None);
        }
        visit::visit_path(self, path);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if !test_only(&call.attrs) {
            self.check_mutation(&call.method);
            visit::visit_expr_method_call(self, call);
        }
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if test_only(&item.attrs) {
            return;
        }
        if item.attrs.iter().any(|a| a.path().is_ident("macro_export")) {
            if let Some(id) = &item.ident {
                self.inventory
                    .root_exports
                    .insert(id.to_string(), self.owner.clone());
            }
        }
        visit::visit_item_macro(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.visit_path(&mac.path);
        self.macro_paths(mac.tokens.clone());
    }
}

pub(super) fn library_graph() -> Graph {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut inventory = Inventory::default();
    Module::root(&mut inventory, &dir).read(&dir.join("lib.rs"));
    inventory.finish()
}

#[test]
fn scan_respects_source_ownership_and_test_boundaries() {
    let src = r#"
        pub use storage::Store as Db;
        mod ui {
            mod child {
                use super::super::{storage::File as Document};
                fn render() { traced!(crate::colors::palette()); }
            }
        }
        mod storage {
            #[cfg(all(unix, test))]
            mod tests { use crate::ui::*; }
            fn f() { #[cfg(test)] crate::ui::render(); }
            #[cfg(any(test, windows))]
            use crate::colors;
        }
        mod colors { use crate::Db; }
    "#;
    let mut inventory = Inventory::default();
    Module::root(&mut inventory, Path::new(".")).visit_file(&syn::parse_file(src).unwrap());
    let graph = inventory.finish();
    assert_eq!(graph["ui"], ["storage".into(), "colors".into()].into());
    assert_eq!(graph["storage"], ["colors".into()].into());
    assert_eq!(graph["colors"], ["storage".into()].into());
    assert!(super::dependencies(&graph, "storage").contains("storage"));
}

#[test]
#[should_panic(expected = "outside the document mutation boundary")]
fn catches_qualified_raw_replacement_in_macro_arguments() {
    let mut inventory = Inventory::default();
    let sample = syn::parse_file(
        "mod ui { fn f() { trace!(crate::buffer::Buffer::replace_range_raw(b, r, s)); } }",
    )
    .unwrap();
    Module::root(&mut inventory, Path::new(".")).visit_file(&sample);
}
