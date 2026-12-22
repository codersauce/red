//! Husk language-server state and request handlers.

use std::collections::HashSet;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use husk_analysis::{
    AnalysisDiagnostic, DiagnosticSeverity as AnalysisDiagnosticSeverity, Document,
    Position as AnalysisPosition, Symbol, SymbolId, SymbolKind, Workspace, format_source,
};
use husk_ast::ItemKind;
use husk_lexer::{KEYWORDS, Lexer, TokenKind};
use husk_package::discover_manifest;
use husk_semantic::SemanticProfile;
use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range};
use serde_json::{Map, Value, json};

use crate::dependencies::index_dependencies;
use crate::protocol::{read_message, write_message};
use crate::uri::{file_path, file_uri};

const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "enum",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "function",
    "method",
    "keyword",
    "string",
    "number",
    "operator",
    "comment",
];

/// Host-selected defaults for a Husk language-server process.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub profile: SemanticProfile,
    pub trusted_declarations: Vec<String>,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            profile: SemanticProfile::Native,
            trusted_declarations: Vec::new(),
        }
    }
}

/// Run one Husk LSP session over process standard input and output.
pub fn run_stdio(options: ServerOptions) -> anyhow::Result<()> {
    run_stdio_with_host(options, None)
}

/// Use host-selected language settings when the client opts in at initialization.
pub fn run_stdio_with_host(
    options: ServerOptions,
    host: Option<husk_analysis::LanguageHost>,
) -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    let mut server = Server::new(options);
    server.host = host;
    while let Some(message) = read_message(&mut reader)? {
        let responses = server.handle(message);
        for response in responses {
            write_message(&mut writer, &response)?;
        }
        if server.exited {
            break;
        }
    }
    Ok(())
}

struct Server {
    host: Option<husk_analysis::LanguageHost>,
    options: ServerOptions,
    workspace: Option<Workspace>,
    shutdown_requested: bool,
    exited: bool,
    dependency_diagnostics: Vec<String>,
    cache: crate::dependencies::DependencyCache,
}

impl Server {
    fn new(options: ServerOptions) -> Self {
        Self {
            options,
            host: None,
            workspace: None,
            shutdown_requested: false,
            exited: false,
            dependency_diagnostics: Vec::new(),
            cache: Default::default(),
        }
    }

    fn handle(&mut self, message: Value) -> Vec<Value> {
        let Some(object) = message.as_object() else {
            return vec![error_response(
                Value::Null,
                -32600,
                "JSON-RPC message must be an object",
            )];
        };
        let id = object.get("id").cloned();
        let method = object.get("method").and_then(Value::as_str);
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        match (id, method) {
            (Some(id), Some(method)) => {
                if self.shutdown_requested {
                    return vec![error_response(id, -32600, "shutdown already requested")];
                }
                if self.workspace.is_none() && method != "initialize" {
                    return vec![error_response(
                        id,
                        -32002,
                        "Husk language server is not initialized",
                    )];
                }
                vec![match self.handle_request(method, params) {
                    Ok(result) => success_response(id, result),
                    Err(error) => error_response(id, -32603, &format!("{error:#}")),
                }]
            }
            // Outside the initialized lifetime, only `exit` has an effect.
            (None, Some(method))
                if method != "exit" && (self.workspace.is_none() || self.shutdown_requested) =>
            {
                Vec::new()
            }
            (None, Some(method)) => {
                self.handle_notification(method, params)
                    .unwrap_or_else(|error| {
                        vec![notification(
                            "window/logMessage",
                            json!({"type": 1, "message": format!("{error:#}")}),
                        )]
                    })
            }
            (Some(id), None) => vec![error_response(
                id,
                -32600,
                "JSON-RPC request omitted method",
            )],
            (None, None) => Vec::new(),
        }
    }

    fn handle_request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        match method {
            "initialize" => self.initialize(params),
            "shutdown" => {
                self.shutdown_requested = true;
                Ok(Value::Null)
            }
            "textDocument/diagnostic" => self.document_diagnostic(params),
            "workspace/diagnostic" => Ok(json!({"items": []})),
            "textDocument/completion" => self.completion(params),
            "completionItem/resolve" => Ok(params),
            "textDocument/hover" => self.hover(params),
            "textDocument/signatureHelp" => self.signature_help(params),
            "textDocument/definition"
            | "textDocument/declaration"
            | "textDocument/typeDefinition"
            | "textDocument/implementation" => self.definition(params),
            "textDocument/references" => self.references(params),
            "textDocument/documentHighlight" => self.document_highlight(params),
            "textDocument/prepareRename" => self.prepare_rename(params),
            "textDocument/rename" => self.rename(params),
            "textDocument/documentSymbol" => self.document_symbols(params),
            "workspace/symbol" => self.workspace_symbols(params),
            "textDocument/semanticTokens/full" => self.semantic_tokens(params),
            "textDocument/inlayHint" => self.inlay_hints(params),
            "textDocument/foldingRange" => self.folding_ranges(params),
            "textDocument/selectionRange" => self.selection_ranges(params),
            "textDocument/codeAction" => self.code_actions(params),
            "textDocument/formatting" => self.format_document(params, false),
            "textDocument/rangeFormatting" => self.format_document(params, true),
            "textDocument/prepareCallHierarchy" => self.prepare_call_hierarchy(params),
            "callHierarchy/incomingCalls" => self.call_hierarchy(params, true),
            "callHierarchy/outgoingCalls" => self.call_hierarchy(params, false),
            "textDocument/documentLink" | "textDocument/colorPresentation" => Ok(json!([])),
            _ => anyhow::bail!("unsupported LSP request `{method}`"),
        }
    }

    fn handle_notification(&mut self, method: &str, params: Value) -> anyhow::Result<Vec<Value>> {
        // Generated documents belong to the dependency index. Late client
        // notifications must not resurrect a superseded digest.
        if matches!(
            method,
            "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
        ) && is_dependency_stub(&file_path(text_document_uri(&params)?)?)
        {
            return Ok(Vec::new());
        }
        let revision = self
            .workspace
            .as_ref()
            .map_or(0, Workspace::surface_revision);
        match method {
            "initialized" => Ok(Vec::new()),
            "exit" => {
                self.exited = true;
                Ok(Vec::new())
            }
            // Each request finishes before the next message is read, so a
            // cancellation never has outstanding work to stop.
            "$/cancelRequest" => Ok(Vec::new()),
            "textDocument/didOpen" => {
                let item = params
                    .get("textDocument")
                    .context("didOpen omitted textDocument")?;
                let uri = required_str(item, "uri")?;
                let path = file_path(uri)?;
                let version = item
                    .get("version")
                    .and_then(Value::as_i64)
                    .and_then(|version| i32::try_from(version).ok())
                    .unwrap_or(1);
                let text = required_str(item, "text")?;
                self.workspace_mut()?
                    .update(&path, version, Arc::<str>::from(text))?;
                self.publish_after(revision, Some(&path))
            }
            "textDocument/didChange" => {
                let document = params
                    .get("textDocument")
                    .context("didChange omitted textDocument")?;
                let uri = required_str(document, "uri")?;
                let path = file_path(uri)?;
                let version = document
                    .get("version")
                    .and_then(Value::as_i64)
                    .and_then(|version| i32::try_from(version).ok())
                    .context("didChange omitted a valid document version")?;
                let changes = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .context("didChange omitted contentChanges")?;
                self.apply_changes(&path, version, changes)?;
                self.publish_after(revision, Some(&path))
            }
            "textDocument/didClose" => {
                let uri = text_document_uri(&params)?;
                let path = file_path(uri)?;
                self.workspace_mut()?.close(&path)?;
                let mut notifications = self.publish_after(revision, None)?;
                notifications.push(notification(
                    "textDocument/publishDiagnostics",
                    json!({"uri":uri,"diagnostics":[]}),
                ));
                Ok(notifications)
            }
            "textDocument/didSave" | "workspace/didChangeWatchedFiles" => {
                let root = self.workspace()?.root().to_owned();
                let index = index_dependencies(&root, &mut self.cache);
                self.workspace_mut()?
                    .refresh_dependencies(index.modules, index.stubs)?;
                self.dependency_diagnostics = index.diagnostics;
                self.publish_after(revision, None)
            }
            "workspace/didChangeConfiguration" => {
                if let Some(profile) = params
                    .pointer("/settings/husk/semanticProfile")
                    .and_then(Value::as_str)
                {
                    self.workspace_mut()?.set_profile(parse_profile(profile)?);
                }
                if let Some(flags) = parse_flags(params.pointer("/settings/husk/cfgFlags")) {
                    self.workspace_mut()?.set_cfg_flags(flags);
                }
                self.publish_after(revision, None)
            }
            _ => Ok(Vec::new()),
        }
    }

    fn initialize(&mut self, params: Value) -> anyhow::Result<Value> {
        anyhow::ensure!(self.workspace.is_none(), "server is already initialized");
        let root = workspace_root(&params)?;
        let initialization = params
            .get("initializationOptions")
            .and_then(Value::as_object);
        let explicit_profile = initialization
            .and_then(|options| options.get("semanticProfile"))
            .and_then(Value::as_str)
            .map(parse_profile)
            .transpose()?;
        let loose_profile = initialization
            .and_then(|options| options.get("looseSemanticProfile"))
            .and_then(Value::as_str)
            .map(parse_profile)
            .transpose()?;
        let profile = explicit_profile.unwrap_or_else(|| {
            if discover_manifest(&root).is_ok() {
                SemanticProfile::Native
            } else {
                loose_profile.unwrap_or(self.options.profile)
            }
        });
        let dependencies = index_dependencies(&root, &mut self.cache);
        let mut workspace =
            Workspace::open_indexed(&root, profile, dependencies.modules, dependencies.stubs)?;
        if let Some(flags) = parse_flags(params.pointer("/initializationOptions/cfgFlags")) {
            workspace.set_cfg_flags(flags);
        }
        let mut declarations = self.options.trusted_declarations.clone();
        if let Some(extra) = initialization
            .and_then(|options| options.get("declarations"))
            .and_then(Value::as_array)
        {
            declarations.extend(
                extra
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string),
            );
        }
        let host = self.host.filter(|_| {
            params
                .pointer("/initializationOptions/useLanguageHost")
                .and_then(Value::as_bool)
                == Some(true)
        });
        if let Some(host) = host {
            declarations.retain(|s| s != (host.declarations)(SemanticProfile::LegacyJavaScript));
        }
        if !declarations.is_empty() {
            workspace.set_trusted_declaration_sources(declarations)?;
        }
        if let Some(host) = host {
            let registered = params
                .pointer("/initializationOptions/legacyEntries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect();
            workspace.set_language_host(
                host,
                explicit_profile,
                loose_profile.unwrap_or(self.options.profile),
                registered,
            )?;
        }
        self.dependency_diagnostics = dependencies.diagnostics;
        self.workspace = Some(workspace);

        Ok(json!({
            "capabilities": {
                "positionEncoding": "utf-16",
                "textDocumentSync": {
                    "openClose": true,
                    "change": 2,
                    "save": true
                },
                "diagnosticProvider": {
                    "identifier": "husk",
                    "interFileDependencies": true,
                    "workspaceDiagnostics": false
                },
                "completionProvider": {
                    "resolveProvider": true,
                    "triggerCharacters": [".", ":", "<"]
                },
                "hoverProvider": true,
                "signatureHelpProvider": {
                    "triggerCharacters": ["(", ",", "<"],
                    "retriggerCharacters": [","]
                },
                "definitionProvider": true,
                "declarationProvider": true,
                "typeDefinitionProvider": true,
                "implementationProvider": true,
                "referencesProvider": true,
                "documentHighlightProvider": true,
                "documentSymbolProvider": true,
                "workspaceSymbolProvider": true,
                "renameProvider": {"prepareProvider": true},
                "semanticTokensProvider": {
                    "legend": {
                        "tokenTypes": TOKEN_TYPES,
                        "tokenModifiers": ["declaration", "definition", "readonly", "static", "defaultLibrary"]
                    },
                    "full": true,
                    "range": false
                },
                "inlayHintProvider": true,
                "foldingRangeProvider": true,
                "selectionRangeProvider": true,
                "codeActionProvider": {
                    "codeActionKinds": ["quickfix", "source.organizeImports"],
                    "resolveProvider": false
                },
                "documentFormattingProvider": true,
                "documentRangeFormattingProvider": true,
                "callHierarchyProvider": true
            },
            "serverInfo": {
                "name": "husk-lsp",
                "version": env!("CARGO_PKG_VERSION")
            }
        }))
    }

    fn document_diagnostic(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let diagnostics = self.diagnostics_for_path(&path)?;
        Ok(json!({
            "kind": "full",
            "items": diagnostics,
        }))
    }

    fn completion(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let document = self.document(&path)?;
        let (prefix, qualifier) = completion_context(document.text(), byte);
        let mut items = self
            .workspace()?
            .completions(&path, &prefix)
            .into_iter()
            .filter(|symbol| {
                qualifier.as_ref().is_none_or(|qualifier| {
                    symbol.container.as_deref() == Some(qualifier)
                        || symbol.qualified_name.starts_with(&format!("{qualifier}::"))
                })
            })
            .map(completion_item)
            .collect::<Vec<_>>();
        if qualifier.is_none() {
            items.extend(
                KEYWORDS
                    .iter()
                    .filter(|keyword| keyword.starts_with(&prefix))
                    .map(|keyword| {
                        json!({
                            "label": keyword,
                            "kind": 14,
                            "detail": "Husk keyword",
                            "sortText": format!("9-{keyword}")
                        })
                    }),
            );
        }
        Ok(json!({"isIncomplete": false, "items": items}))
    }

    fn hover(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let document = self.document(&path)?;
        if let Some(hover) = document.hover(byte) {
            let mut value = format!("```husk\n{}\n```", hover.signature);
            if let Some(docs) = &hover.docs {
                value.push_str("\n\n");
                value.push_str(docs);
            }
            return Ok(json!({
                "contents": {"kind": "markdown", "value": value}
            }));
        }
        let Some((_, symbol)) = self.symbol_at(&path, byte) else {
            return Ok(Value::Null);
        };
        let mut value = format!("```husk\n{}\n```", symbol.detail);
        if let Some(documentation) = &symbol.documentation {
            value.push_str("\n\n");
            value.push_str(documentation);
        }
        Ok(json!({
            "contents": {"kind": "markdown", "value": value},
            "range": self.range(document, &symbol.span)
        }))
    }

    fn signature_help(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let document = self.document(&path)?;
        let Some((name, active_parameter)) = call_context(document.text(), byte) else {
            return Ok(Value::Null);
        };
        let Some((_, symbol)) = self.workspace()?.symbol_named(&name) else {
            return Ok(Value::Null);
        };
        let parameters = signature_parameters(&symbol.detail);
        Ok(json!({
            "signatures": [{
                "label": symbol.detail,
                "documentation": symbol.documentation.as_ref().map(|documentation| json!({
                    "kind": "markdown",
                    "value": documentation
                })),
                "parameters": parameters.iter().map(|parameter| json!({"label": parameter})).collect::<Vec<_>>(),
                "activeParameter": active_parameter.min(parameters.len().saturating_sub(1))
            }],
            "activeSignature": 0,
            "activeParameter": active_parameter.min(parameters.len().saturating_sub(1))
        }))
    }

    fn definition(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let Some((definition_document, symbol)) = self.symbol_at(&path, byte) else {
            return Ok(Value::Null);
        };
        location(definition_document, &symbol.span)
    }

    fn references(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let Some((_, symbol)) = self.symbol_at(&path, byte) else {
            return Ok(json!([]));
        };
        let include_declaration = params
            .pointer("/context/includeDeclaration")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut locations = Vec::new();
        for occurrence in self.workspace()?.references(&symbol.id) {
            if !include_declaration && occurrence.is_definition {
                continue;
            }
            let document = self.document(&occurrence.path)?;
            locations.push(location(document, &occurrence.span)?);
        }
        if !symbol.is_local() && locations.len() <= usize::from(include_declaration) {
            locations.extend(self.textual_references(&symbol.name, include_declaration)?);
            deduplicate_locations(&mut locations);
        }
        Ok(Value::Array(locations))
    }

    fn document_highlight(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let Some((_, symbol)) = self.symbol_at(&path, byte) else {
            return Ok(json!([]));
        };
        let document = self.document(&path)?;
        let mut highlights = self
            .workspace()?
            .references(&symbol.id)
            .into_iter()
            .filter(|occurrence| occurrence.path == path)
            .map(|occurrence| {
                json!({
                    "range": self.range(document, &occurrence.span),
                    "kind": if occurrence.is_definition { 3 } else { 2 }
                })
            })
            .collect::<Vec<_>>();
        if !symbol.is_local() && highlights.len() <= 1 {
            highlights = word_occurrences(document.text(), &symbol.name)
                .into_iter()
                .filter(|r| document.is_active(r.start))
                .map(|range| {
                    json!({
                        "range": self.range(document, &range),
                        "kind": if range == symbol.span { 3 } else { 2 }
                    })
                })
                .collect();
        }
        Ok(Value::Array(highlights))
    }

    fn rename_target(
        &self,
        path: &Path,
        byte: usize,
    ) -> Option<(&Document, &Symbol, std::ops::Range<usize>)> {
        let document = self.workspace.as_ref()?.document(path)?;
        let (definition, symbol) = self.symbol_at(path, byte)?;
        let span = document
            .occurrence_at(byte)
            .filter(|o| o.id == symbol.id)
            .map(|o| o.span.clone())
            .or_else(|| word_range(document.text(), byte))?;
        Some((definition, symbol, span))
    }

    fn prepare_rename(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let Some((document, symbol, span)) = self.rename_target(&path, byte) else {
            return Ok(Value::Null);
        };
        anyhow::ensure!(
            !is_dependency_stub(document.path()),
            "external dependency symbols are read-only"
        );
        Ok(json!({
            "range": self.range(self.document(&path)?,&span),
            "placeholder": symbol.name
        }))
    }

    fn rename(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let new_name = required_str(&params, "newName")?;
        let Some((definition_document, symbol, _)) = self.rename_target(&path, byte) else {
            return Ok(Value::Null);
        };
        anyhow::ensure!(
            !is_dependency_stub(definition_document.path()),
            "external dependency symbols are read-only"
        );
        self.workspace()?
            .validate_rename(definition_document, symbol, new_name)?;
        let mut changes = Map::new();
        for occurrence in self.workspace()?.references(&symbol.id) {
            if is_dependency_stub(&occurrence.path) {
                continue;
            }
            let document = self.document(&occurrence.path)?;
            changes
                .entry(file_uri(document.path())?)
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .expect("workspace edit entry is initialized as an array")
                .push(json!({
                    "range": self.range(document, &occurrence.span),
                    "newText": document.rename_text(occurrence,new_name)
                }));
        }
        Ok(json!({"changes": changes}))
    }

    fn document_symbols(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        Ok(Value::Array(
            document
                .symbols()
                .iter()
                .filter(|symbol| {
                    !matches!(
                        symbol.kind,
                        SymbolKind::Variable | SymbolKind::Parameter | SymbolKind::TypeParameter
                    )
                })
                .map(|symbol| {
                    json!({
                        "name": symbol.name,
                        "detail": symbol.detail,
                        "kind": lsp_symbol_kind(symbol.kind),
                        "range": self.range(document, &symbol.full_span),
                        "selectionRange": self.range(document, &symbol.span)
                    })
                })
                .collect(),
        ))
    }

    fn workspace_symbols(&self, params: Value) -> anyhow::Result<Value> {
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        let mut symbols = Vec::new();
        for (path, symbol) in self.workspace()?.workspace_symbols(query) {
            let document = self.document(path)?;
            symbols.push(json!({
                "name": symbol.name,
                "kind": lsp_symbol_kind(symbol.kind),
                "containerName": symbol.container,
                "location": location(document, &symbol.span)?
            }));
        }
        Ok(Value::Array(symbols))
    }

    fn semantic_tokens(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        let mut absolute = Vec::<(u32, u32, u32, u32, u32)>::new();
        for token in Lexer::new(document.text()) {
            if matches!(token.kind, TokenKind::Eof) || token.span.range.is_empty() {
                continue;
            }
            let token_type = match &token.kind {
                TokenKind::Keyword(_) => 11,
                TokenKind::StringLiteral(_) => 12,
                TokenKind::IntLiteral(_) | TokenKind::FloatLiteral(_) => 13,
                TokenKind::Ident(_) => document
                    .symbols()
                    .iter()
                    .find(|symbol| symbol.span == token.span.range)
                    .map_or(6, |symbol| semantic_token_kind(symbol.kind)),
                TokenKind::LParen
                | TokenKind::RParen
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::Comma
                | TokenKind::Colon
                | TokenKind::ColonColon
                | TokenKind::Semicolon
                | TokenKind::Dot
                | TokenKind::LBracket
                | TokenKind::RBracket
                | TokenKind::Hash => continue,
                _ => 14,
            };
            let range = document.position_range(&token.span.range);
            if range.start.line != range.end.line {
                continue;
            }
            absolute.push((
                range.start.line,
                range.start.character,
                range.end.character.saturating_sub(range.start.character),
                token_type,
                0,
            ));
        }
        absolute.sort_unstable();
        let mut data = Vec::with_capacity(absolute.len() * 5);
        let mut previous_line = 0;
        let mut previous_start = 0;
        for (line, start, length, token_type, modifiers) in absolute {
            let delta_line = line.saturating_sub(previous_line);
            let delta_start = if delta_line == 0 {
                start.saturating_sub(previous_start)
            } else {
                start
            };
            data.extend([delta_line, delta_start, length, token_type, modifiers]);
            previous_line = line;
            previous_start = start;
        }
        Ok(json!({"data": data}))
    }

    fn inlay_hints(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        let hints = document
            .symbols()
            .iter()
            .filter(|symbol| symbol.kind == SymbolKind::Variable)
            .filter_map(|symbol| {
                let hover = document.hover(symbol.span.start)?;
                let (_, ty) = hover.signature.split_once(':')?;
                Some(json!({
                    "position": to_lsp_position(document.position_range(&symbol.span).end),
                    "label": format!(": {}", ty.trim()),
                    "kind": 1,
                    "paddingLeft": false,
                    "paddingRight": true
                }))
            })
            .collect::<Vec<_>>();
        Ok(Value::Array(hints))
    }

    fn folding_ranges(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        let ranges = document
            .syntax()
            .items
            .iter()
            .filter_map(|item| {
                let range = document.position_range(&item.span.range);
                (range.end.line > range.start.line).then(|| {
                    json!({
                        "startLine": range.start.line,
                        "startCharacter": range.start.character,
                        "endLine": range.end.line,
                        "endCharacter": range.end.character,
                        "kind": if matches!(item.kind, ItemKind::Use { .. }) { "imports" } else { "region" }
                    })
                })
            })
            .collect::<Vec<_>>();
        Ok(Value::Array(ranges))
    }

    fn selection_ranges(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        let positions = params
            .get("positions")
            .and_then(Value::as_array)
            .context("selectionRange omitted positions")?;
        let end = document
            .position_range(&(document.text().len()..document.text().len()))
            .end;
        let document_range = json!({
            "start": {"line": 0, "character": 0},
            "end": to_lsp_position(end)
        });
        let mut selections = Vec::new();
        for position in positions {
            let position = parse_position(position)?;
            let byte = document
                .byte_offset(position)
                .context("selection position is not a UTF-16 boundary")?;
            let word = word_range(document.text(), byte).unwrap_or(byte..byte);
            let line = line_range(document.text(), byte);
            selections.push(json!({
                "range": self.range(document, &word),
                "parent": {
                    "range": self.range(document, &line),
                    "parent": {"range": document_range}
                }
            }));
        }
        Ok(Value::Array(selections))
    }

    fn code_actions(&self, params: Value) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        let uri = file_uri(document.path())?;
        let mut actions = Vec::new();
        if let Some(diagnostics) = params
            .pointer("/context/diagnostics")
            .and_then(Value::as_array)
        {
            for diagnostic in diagnostics {
                let code = diagnostic.get("code").and_then(Value::as_str);
                let message = diagnostic
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if code == Some("HUSK-P0001")
                    && (message.contains("`;`")
                        || message.to_ascii_lowercase().contains("semicolon"))
                    && let Some(end) = diagnostic.pointer("/range/end")
                {
                    actions.push(json!({
                        "title": "Insert missing semicolon",
                        "kind": "quickfix",
                        "isPreferred": true,
                        "diagnostics": [diagnostic],
                        "edit": {
                            "changes": {
                                uri.clone(): [{
                                    "range": {"start": end, "end": end},
                                    "newText": ";"
                                }]
                            }
                        }
                    }));
                }
            }
        }
        if let Some((range, replacement)) = organize_imports(document) {
            actions.push(json!({
                "title": "Organize Husk imports",
                "kind": "source.organizeImports",
                "isPreferred": true,
                "edit": {
                    "changes": {
                        uri: [{
                            "range": self.range(document, &range),
                            "newText": replacement
                        }]
                    }
                }
            }));
        }
        Ok(Value::Array(actions))
    }

    fn format_document(&self, params: Value, range_only: bool) -> anyhow::Result<Value> {
        let path = file_path(text_document_uri(&params)?)?;
        let document = self.document(&path)?;
        let tab_size = params
            .get("options")
            .and_then(|options| options.get("tabSize"))
            .and_then(Value::as_u64)
            .and_then(|size| usize::try_from(size).ok())
            .unwrap_or(4);
        let formatted = format_source(document.text(), tab_size);
        if formatted == document.text() {
            return Ok(json!([]));
        }
        if range_only {
            let requested = params
                .get("range")
                .context("rangeFormatting omitted range")?;
            let start = parse_position(
                requested
                    .get("start")
                    .context("format range omitted start")?,
            )?;
            let end = parse_position(requested.get("end").context("format range omitted end")?)?;
            let last_line = if end.character == 0 && end.line > start.line {
                end.line - 1
            } else {
                end.line
            };
            let original_range = complete_line_range(document, start.line, last_line)?;
            let formatted_index = husk_analysis::LineIndex::new(&formatted);
            let formatted_start = formatted_index
                .byte_offset(
                    &formatted,
                    AnalysisPosition {
                        line: start.line,
                        character: 0,
                    },
                )
                .context("formatted range starts outside document")?;
            let formatted_end = formatted_line_end(&formatted, &formatted_index, last_line)?;
            return Ok(json!([{
                "range": self.range(document, &original_range),
                "newText": &formatted[formatted_start..formatted_end]
            }]));
        }
        Ok(json!([{
            "range": {
                "start": {"line": 0, "character": 0},
                "end": to_lsp_position(
                    document.position_range(&(document.text().len()..document.text().len())).end
                )
            },
            "newText": formatted
        }]))
    }

    fn prepare_call_hierarchy(&self, params: Value) -> anyhow::Result<Value> {
        let (path, byte) = self.document_position(&params)?;
        let Some((document, symbol)) = self.workspace()?.callable_at(&path, byte) else {
            return Ok(json!([]));
        };
        Ok(Value::Array(vec![
            self.call_hierarchy_item(document, symbol)?,
        ]))
    }

    fn call_hierarchy(&self, params: Value, incoming: bool) -> anyhow::Result<Value> {
        let id = call_hierarchy_symbol_id(&params)?;
        let mut calls = Vec::new();
        for edge in self.workspace()?.call_edges() {
            let (anchor, other, field) = if incoming {
                (edge.callee, edge.caller, "from")
            } else {
                (edge.caller, edge.callee, "to")
            };
            if anchor.1.id != id {
                continue;
            }
            calls.push(json!({
                (field):self.call_hierarchy_item(other.0,other.1)?,
                "fromRanges":edge.ranges.iter().map(|r| self.range(edge.caller.0,r)).collect::<Vec<_>>()
            }));
        }
        Ok(Value::Array(calls))
    }

    fn call_hierarchy_item(&self, document: &Document, symbol: &Symbol) -> anyhow::Result<Value> {
        Ok(json!({
            "name": symbol.name,
            "kind": lsp_symbol_kind(symbol.kind),
            "uri": file_uri(document.path())?,
            "range": self.range(document, &symbol.full_span),
            "selectionRange": self.range(document, &symbol.span),
            "detail": symbol.detail,
            "data": {"symbolId": symbol.id.0}
        }))
    }

    fn apply_changes(
        &mut self,
        path: &Path,
        version: i32,
        changes: &[Value],
    ) -> anyhow::Result<()> {
        let current = self.document(path)?;
        if version <= current.version() {
            return Ok(());
        }
        let mut text = current.text().to_string();
        for change in changes {
            let replacement = required_str(change, "text")?;
            if let Some(range) = change.get("range") {
                let start =
                    parse_position(range.get("start").context("change range omitted start")?)?;
                let end = parse_position(range.get("end").context("change range omitted end")?)?;
                let index = husk_analysis::LineIndex::new(&text);
                let start = index
                    .byte_offset(&text, start)
                    .context("change start splits a UTF-16 scalar")?;
                let end = index
                    .byte_offset(&text, end)
                    .context("change end splits a UTF-16 scalar")?;
                anyhow::ensure!(start <= end, "change range is reversed");
                text.replace_range(start..end, replacement);
            } else {
                text.clear();
                text.push_str(replacement);
            }
        }
        self.workspace_mut()?
            .update(path, version, Arc::<str>::from(text))?;
        Ok(())
    }

    fn publish_after(&self, revision: u64, edited: Option<&Path>) -> anyhow::Result<Vec<Value>> {
        let workspace = self.workspace()?;
        let mut messages = Vec::new();
        if let Some(path) = edited {
            messages.push(self.publish_diagnostics(path)?);
        }
        if revision != workspace.surface_revision() {
            let current = edited
                .and_then(|p| workspace.document(p))
                .map(Document::path);
            for doc in workspace.documents().filter(|doc| {
                doc.is_overlay() && Some(doc.path()) != current && !is_dependency_stub(doc.path())
            }) {
                messages.push(self.publish_diagnostics(doc.path())?);
            }
        }
        Ok(messages)
    }

    fn publish_diagnostics(&self, path: &Path) -> anyhow::Result<Value> {
        Ok(notification(
            "textDocument/publishDiagnostics",
            json!({
                "uri": file_uri(path)?,
                "version": self.document(path)?.version(),
                "diagnostics": self.diagnostics_for_path(path)?
            }),
        ))
    }

    fn diagnostics_for_path(&self, path: &Path) -> anyhow::Result<Vec<Diagnostic>> {
        let document = self.document(path)?;
        let mut diagnostics = document
            .diagnostics()
            .iter()
            .map(|diagnostic| to_lsp_diagnostic(document, diagnostic))
            .collect::<Vec<_>>();
        if !is_dependency_stub(path) {
            diagnostics.extend(
                self.workspace()?
                    .package_diagnostics()
                    .iter()
                    .map(|diagnostic| to_lsp_diagnostic(document, diagnostic)),
            );
            diagnostics.extend(
                self.dependency_diagnostics
                    .iter()
                    .map(|message| Diagnostic {
                        range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                        severity: Some(DiagnosticSeverity::WARNING),
                        code: Some(NumberOrString::String("HUSK-DEP0001".to_string())),
                        code_description: None,
                        source: Some("husk-lsp".to_string()),
                        message: message.clone(),
                        related_information: None,
                        tags: None,
                        data: None,
                    }),
            );
        }
        Ok(diagnostics)
    }

    fn document_position(&self, params: &Value) -> anyhow::Result<(PathBuf, usize)> {
        let path = file_path(text_document_uri(params)?)?;
        let position = parse_position(params.get("position").context("request omitted position")?)?;
        let byte = self
            .document(&path)?
            .byte_offset(position)
            .context("position splits a UTF-16 scalar or is outside the document")?;
        Ok((path, byte))
    }

    fn symbol_at(&self, path: &Path, byte: usize) -> Option<(&Document, &Symbol)> {
        let workspace = self.workspace.as_ref()?;
        if let Some(symbol) = workspace.symbol_at(path, byte) {
            return workspace.definition(&symbol.id);
        }
        let document = workspace.document(path)?;
        if !document.is_active(byte) {
            return None;
        }
        let word = word_at(document.text(), byte)?;
        let qualified =
            qualifier_before(document.text(), byte).map(|qualifier| format!("{qualifier}::{word}"));
        qualified
            .as_deref()
            .and_then(|qualified| workspace.nonlocal_named(qualified))
            .or_else(|| workspace.nonlocal_named(word))
    }

    fn textual_references(
        &self,
        name: &str,
        include_declaration: bool,
    ) -> anyhow::Result<Vec<Value>> {
        let mut locations = Vec::new();
        for document in self.workspace()?.documents() {
            if is_dependency_stub(document.path()) && !include_declaration {
                continue;
            }
            for range in word_occurrences(document.text(), name)
                .into_iter()
                .filter(|r| document.is_active(r.start))
            {
                locations.push(location(document, &range)?);
            }
        }
        Ok(locations)
    }

    fn workspace(&self) -> anyhow::Result<&Workspace> {
        self.workspace
            .as_ref()
            .context("Husk language server is not initialized")
    }

    fn workspace_mut(&mut self) -> anyhow::Result<&mut Workspace> {
        self.workspace
            .as_mut()
            .context("Husk language server is not initialized")
    }

    fn document(&self, path: &Path) -> anyhow::Result<&Document> {
        self.workspace()?
            .document(path)
            .with_context(|| format!("Husk document `{}` is not indexed", path.display()))
    }

    fn range(&self, document: &Document, range: &std::ops::Range<usize>) -> Value {
        let range = document.position_range(range);
        json!({
            "start": to_lsp_position(range.start),
            "end": to_lsp_position(range.end)
        })
    }
}

fn workspace_root(params: &Value) -> anyhow::Result<PathBuf> {
    if let Some(uri) = params
        .get("workspaceFolders")
        .and_then(Value::as_array)
        .and_then(|folders| folders.first())
        .and_then(|folder| folder.get("uri"))
        .and_then(Value::as_str)
    {
        return file_path(uri);
    }
    if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
        return file_path(uri);
    }
    if let Some(path) = params.get("rootPath").and_then(Value::as_str) {
        return Ok(PathBuf::from(path));
    }
    std::env::current_dir().context("resolve default LSP workspace")
}

fn parse_flags(value: Option<&Value>) -> Option<impl Iterator<Item = String> + '_> {
    Some(
        value?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string),
    )
}

fn parse_profile(profile: &str) -> anyhow::Result<SemanticProfile> {
    SemanticProfile::parse(profile)
        .ok_or_else(|| anyhow::anyhow!("unknown Husk semantic profile `{profile}`"))
}

fn text_document_uri(params: &Value) -> anyhow::Result<&str> {
    params
        .get("textDocument")
        .and_then(|document| document.get("uri"))
        .and_then(Value::as_str)
        .context("request omitted textDocument.uri")
}

fn required_str<'a>(object: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("request omitted string `{key}`"))
}

fn parse_position(value: &Value) -> anyhow::Result<AnalysisPosition> {
    let line = value
        .get("line")
        .and_then(Value::as_u64)
        .and_then(|line| u32::try_from(line).ok())
        .context("position omitted a valid line")?;
    let character = value
        .get("character")
        .and_then(Value::as_u64)
        .and_then(|character| u32::try_from(character).ok())
        .context("position omitted a valid character")?;
    Ok(AnalysisPosition { line, character })
}

fn to_lsp_position(position: AnalysisPosition) -> Value {
    json!({"line": position.line, "character": position.character})
}

fn to_lsp_diagnostic(document: &Document, diagnostic: &AnalysisDiagnostic) -> Diagnostic {
    let range = document.position_range(&diagnostic.span);
    Diagnostic {
        range: Range::new(
            Position::new(range.start.line, range.start.character),
            Position::new(range.end.line, range.end.character),
        ),
        severity: Some(match diagnostic.severity {
            AnalysisDiagnosticSeverity::Error => DiagnosticSeverity::ERROR,
            AnalysisDiagnosticSeverity::Warning => DiagnosticSeverity::WARNING,
            AnalysisDiagnosticSeverity::Information => DiagnosticSeverity::INFORMATION,
        }),
        code: Some(NumberOrString::String(diagnostic.code.clone())),
        code_description: None,
        source: Some(diagnostic.source.to_string()),
        message: diagnostic.message.clone(),
        related_information: None,
        tags: None,
        data: None,
    }
}

fn completion_item(symbol: &Symbol) -> Value {
    let function = matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method);
    let insert_text = function.then(|| format!("{}(${{1}})", symbol.name));
    json!({
        "label": symbol.name,
        "kind": lsp_completion_kind(symbol.kind),
        "detail": symbol.detail,
        "documentation": symbol.documentation.as_ref().map(|documentation| json!({
            "kind": "markdown",
            "value": documentation
        })),
        "insertText": insert_text,
        "insertTextFormat": if function { 2 } else { 1 },
        "filterText": symbol.name,
        "sortText": format!("1-{}", symbol.name),
        "data": {"symbolId": symbol.id.0}
    })
}

fn lsp_completion_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Function => 3,
        SymbolKind::Method => 2,
        SymbolKind::Struct => 22,
        SymbolKind::Enum => 13,
        SymbolKind::Variant => 20,
        SymbolKind::Field | SymbolKind::Property => 5,
        SymbolKind::Module => 9,
        SymbolKind::Variable | SymbolKind::Parameter => 6,
        SymbolKind::Constant => 21,
        SymbolKind::TypeParameter | SymbolKind::TypeAlias | SymbolKind::Trait => 25,
    }
}

fn lsp_symbol_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Module => 2,
        SymbolKind::Function => 12,
        SymbolKind::Method => 6,
        SymbolKind::Struct => 23,
        SymbolKind::Field => 8,
        SymbolKind::Enum => 10,
        SymbolKind::Variant => 22,
        SymbolKind::TypeAlias => 5,
        SymbolKind::Trait => 11,
        SymbolKind::Variable | SymbolKind::Parameter => 13,
        SymbolKind::TypeParameter => 26,
        SymbolKind::Property => 7,
        SymbolKind::Constant => 14,
    }
}

fn semantic_token_kind(kind: SymbolKind) -> u32 {
    match kind {
        SymbolKind::Module => 0,
        SymbolKind::TypeAlias | SymbolKind::Trait => 1,
        SymbolKind::Enum => 2,
        SymbolKind::Struct => 3,
        SymbolKind::TypeParameter => 4,
        SymbolKind::Parameter => 5,
        SymbolKind::Variable | SymbolKind::Constant => 6,
        SymbolKind::Field | SymbolKind::Property => 7,
        SymbolKind::Variant => 8,
        SymbolKind::Function => 9,
        SymbolKind::Method => 10,
    }
}

fn location(document: &Document, range: &std::ops::Range<usize>) -> anyhow::Result<Value> {
    let range = document.position_range(range);
    Ok(json!({
        "uri": file_uri(document.path())?,
        "range": {
            "start": to_lsp_position(range.start),
            "end": to_lsp_position(range.end)
        }
    }))
}

fn completion_context(source: &str, byte: usize) -> (String, Option<String>) {
    let range = word_range(source, byte).unwrap_or(byte..byte);
    let prefix = source[range.start..byte.min(range.end)].to_string();
    let qualifier = qualifier_before(source, range.start).map(ToString::to_string);
    (prefix, qualifier)
}

fn qualifier_before(source: &str, byte: usize) -> Option<&str> {
    let prefix = source[..byte.min(source.len())].trim_end();
    let before_separator = prefix.strip_suffix("::")?;
    let start = before_separator
        .char_indices()
        .rev()
        .find_map(|(index, character)| {
            (!husk_lexer::identifier_continuation(character) && character != ':')
                .then_some(index + character.len_utf8())
        })
        .unwrap_or(0);
    let qualifier = before_separator[start..].trim_matches(':');
    (!qualifier.is_empty()).then_some(qualifier)
}

fn word_at(source: &str, byte: usize) -> Option<&str> {
    let range = word_range(source, byte)?;
    source.get(range)
}

fn word_range(source: &str, byte: usize) -> Option<std::ops::Range<usize>> {
    let byte = byte.min(source.len());
    let mut start = byte;
    while start > 0 {
        let character = source[..start].chars().next_back()?;
        if !husk_lexer::identifier_continuation(character) {
            break;
        }
        start -= character.len_utf8();
    }
    let mut end = byte;
    while end < source.len() {
        let character = source[end..].chars().next()?;
        if !husk_lexer::identifier_continuation(character) {
            break;
        }
        end += character.len_utf8();
    }
    (start < end).then_some(start..end)
}

fn word_occurrences(source: &str, name: &str) -> Vec<std::ops::Range<usize>> {
    source
        .match_indices(name)
        .filter_map(|(start, _)| {
            let end = start + name.len();
            let left = source[..start].chars().next_back();
            let right = source[end..].chars().next();
            let boundary = |character: Option<char>| {
                character.is_none_or(|character| !husk_lexer::identifier_continuation(character))
            };
            (boundary(left) && boundary(right)).then_some(start..end)
        })
        .collect()
}

fn line_range(source: &str, byte: usize) -> std::ops::Range<usize> {
    let byte = byte.min(source.len());
    let start = source[..byte].rfind('\n').map_or(0, |index| index + 1);
    let end = source[byte..]
        .find('\n')
        .map_or(source.len(), |index| byte + index);
    start..end
}

fn complete_line_range(
    document: &Document,
    start_line: u32,
    end_line: u32,
) -> anyhow::Result<std::ops::Range<usize>> {
    let start = document
        .byte_offset(AnalysisPosition {
            line: start_line,
            character: 0,
        })
        .context("format range starts outside document")?;
    let end = formatted_line_end(document.text(), document.line_index(), end_line)?;
    Ok(start..end)
}

fn formatted_line_end(
    source: &str,
    index: &husk_analysis::LineIndex,
    line: u32,
) -> anyhow::Result<usize> {
    index
        .byte_offset(
            source,
            AnalysisPosition {
                line: line.saturating_add(1),
                character: 0,
            },
        )
        .or_else(|| {
            let last = index.position(source, source.len());
            (line == last.line).then_some(source.len())
        })
        .context("format range ends outside document")
}

fn call_context(source: &str, byte: usize) -> Option<(String, usize)> {
    let prefix = &source[..byte.min(source.len())];
    let mut open_parens = Vec::new();
    for token in Lexer::new(prefix) {
        match token.kind {
            TokenKind::LParen => open_parens.push(token.span.range.start),
            TokenKind::RParen => {
                open_parens.pop();
            }
            _ => {}
        }
    }
    let open = open_parens.pop()?;
    let name_end = open;
    let name_range = word_range(source, name_end)?;
    if name_range.end != name_end {
        return None;
    }
    let arguments = &prefix[open + 1..];
    let mut depth = 0usize;
    let mut active = 0usize;
    for token in Lexer::new(arguments) {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                depth = depth.saturating_add(1);
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Comma if depth == 0 => active = active.saturating_add(1),
            _ => {}
        }
    }
    Some((source[name_range].to_string(), active))
}

fn call_hierarchy_symbol_id(params: &Value) -> anyhow::Result<SymbolId> {
    params
        .pointer("/item/data/symbolId")
        .and_then(Value::as_str)
        .map(|id| SymbolId(id.to_string()))
        .context("call hierarchy item omitted its Husk symbol identity")
}

fn signature_parameters(signature: &str) -> Vec<String> {
    let Some((_, after_open)) = signature.split_once('(') else {
        return Vec::new();
    };
    let Some((parameters, _)) = after_open.rsplit_once(')') else {
        return Vec::new();
    };
    parameters
        .split(',')
        .map(str::trim)
        .filter(|parameter| !parameter.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn organize_imports(document: &Document) -> Option<(std::ops::Range<usize>, String)> {
    let mut imports = document
        .syntax()
        .items
        .iter()
        .filter_map(|item| {
            matches!(item.kind, ItemKind::Use { .. }).then_some(item.span.range.clone())
        })
        .collect::<Vec<_>>();
    if imports.len() < 2 {
        return None;
    }
    imports.sort_by_key(|range| range.start);
    let start = imports.first()?.start;
    let end = imports.last()?.end;
    let mut lines = imports
        .iter()
        .filter_map(|range| document.text().get(range.clone()))
        .map(str::trim)
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    let original = lines.clone();
    lines.sort();
    lines.dedup();
    if lines == original {
        return None;
    }
    Some((start..end, format!("{}\n", lines.join("\n"))))
}

fn is_dependency_stub(path: &Path) -> bool {
    path.components()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|components| {
            components[0].as_os_str() == ".husk" && components[1].as_os_str() == "lsp"
        })
}

fn deduplicate_locations(locations: &mut Vec<Value>) {
    let mut seen = HashSet::new();
    locations.retain(|location| {
        serde_json::to_string(location).is_ok_and(|location| seen.insert(location))
    });
}

fn success_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message}
    })
}

fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn host_manifests_select_profiles_per_script_and_refresh_open_overlays() {
        let root = tempfile::tempdir().unwrap();
        let primary = root.path().join("first.hk");
        let other = root.path().join("second.hk");
        let policy = primary.with_extension("profile");
        std::fs::write(&policy, "native").unwrap();
        let mut server = Server::new(ServerOptions::default());
        server.host = Some(husk_analysis::LanguageHost {
            select: |path| {
                Ok(std::fs::read_to_string(path.with_extension("profile"))
                    .ok()
                    .as_deref()
                    .and_then(SemanticProfile::parse))
            },
            declarations: |profile| match profile {
                SemanticProfile::Native => r#"extern "husk" {mod global api {fn checked(n:i32);}}"#,
                SemanticProfile::LegacyJavaScript => {
                    r#"extern "husk" {mod global api {fn checked();}}"#
                }
            },
        });
        server.initialize(json!({"rootUri":file_uri(root.path()).unwrap(),"initializationOptions":{"useLanguageHost":true,"looseSemanticProfile":"legacyJavaScript"}})).unwrap();
        for path in [&primary, &other] {
            server.handle_notification("textDocument/didOpen",json!({"textDocument":{"uri":file_uri(path).unwrap(),"text":"fn probe(){api::checked(false);}","version":1}})).unwrap();
        }
        let errors = |s: &Server, path: &Path| {
            s.workspace()
                .unwrap()
                .document(path)
                .unwrap()
                .diagnostics()
                .len()
        };
        assert_eq!(errors(&server, &primary), 1);
        assert_eq!(errors(&server, &other), 0);
        std::fs::rename(&policy, other.with_extension("profile")).unwrap();
        server
            .handle_notification("workspace/didChangeWatchedFiles", json!({}))
            .unwrap();
        assert_eq!(errors(&server, &primary), 0);
        assert_eq!(errors(&server, &other), 1);
        server
            .handle_notification(
                "workspace/didChangeConfiguration",
                json!({"settings":{"husk":{"semanticProfile":"legacyJavaScript"}}}),
            )
            .unwrap();
        assert_eq!(errors(&server, &other), 0);
    }

    #[test]
    fn completion_context_handles_flat_external_paths() {
        assert_eq!(
            completion_context("serde_json::from", "serde_json::from".len()),
            ("from".to_string(), Some("serde_json".to_string()))
        );
    }

    #[test]
    fn word_search_requires_identifier_boundaries() {
        assert_eq!(
            word_occurrences("value value2 prevalue value", "value"),
            vec![0..5, 22..27]
        );
    }

    #[test]
    fn call_context_counts_top_level_arguments() {
        assert_eq!(
            call_context("build(1, nested(2, 3), ", 23),
            Some(("build".to_string(), 2))
        );
    }

    #[test]
    fn call_hierarchy_reports_real_calls_in_methods_and_ignores_quoted_names() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("graph.hk");
        fs::write(
            &path,
            concat!(
                "fn target() {}\n",
                "fn skip(){ let note=\"target()\"; // target()\n}\n",
                "struct S {} impl S {fn run(&self){target();target();}}\n",
                "fn invoke(s:S){s.run();}\n",
                "struct T {} impl T {fn run(&self){}}\n"
            ),
        )
        .unwrap();
        let mut server = Server::new(ServerOptions::default());
        server
            .handle_request(
                "initialize",
                json!({"rootUri":file_uri(root.path()).unwrap()}),
            )
            .unwrap();
        let prepare = |line, column| {
            server.prepare_call_hierarchy(json!({
            "textDocument":{"uri":file_uri(&path).unwrap()},"position":{"line":line,"character":column}
        })).unwrap()
        };
        assert_eq!(prepare(1, 22), json!([]));
        let input = json!({"item":prepare(0,4)[0]});
        let item = prepare(4, 19);
        assert_eq!(item[0]["name"], "run");
        assert_eq!(item[0]["selectionRange"]["start"]["line"], 3);
        assert!(item[0]["range"]["end"]["character"].as_u64().unwrap() > 42);
        let output = json!({"item":item[0]});
        let incoming = server
            .handle_request("callHierarchy/incomingCalls", input)
            .unwrap();
        let outgoing = server
            .handle_request("callHierarchy/outgoingCalls", output)
            .unwrap();
        assert_eq!(incoming.as_array().unwrap().len(), 1);
        assert_eq!(incoming[0]["from"]["name"], "run");
        assert_eq!(outgoing[0]["to"]["name"], "target");
        assert_eq!(incoming[0]["fromRanges"], outgoing[0]["fromRanges"]);
        assert_eq!(incoming[0]["fromRanges"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn flag_changes_republish_open_diagnostics_and_disable_rename() {
        let root = tempfile::tempdir().unwrap();
        let uri = file_uri(&root.path().canonicalize().unwrap().join("flags.hk")).unwrap();
        let mut server = Server::new(ServerOptions::default());
        server
            .handle_request(
                "initialize",
                json!({"rootUri":file_uri(root.path()).unwrap(),
            "initializationOptions":{"semanticProfile":"native","cfgFlags":["test"]}}),
            )
            .unwrap();
        let published=server.handle_notification("textDocument/didOpen",json!({"textDocument":{
            "uri":uri,"version":0,"text":"#[cfg(test)] fn mode() { missing; }\n#[cfg(not(test))] fn mode() {}"
        }})).unwrap();
        assert!(
            !published[0]["params"]["diagnostics"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let changed = server
            .handle_notification(
                "workspace/didChangeConfiguration",
                json!({"settings":{"husk":{"cfgFlags":[]}}}),
            )
            .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(
            changed[0]["params"],
            json!({"diagnostics":[],"uri":uri,"version":0})
        );
        let target = server
            .handle_request(
                "textDocument/prepareRename",
                json!({"textDocument":{"uri":uri},"position":{"line":0,"character":17}}),
            )
            .unwrap();
        assert!(target.is_null());
    }

    #[test]
    fn rename_uses_the_lexical_declaration_and_the_requested_utf16_range() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap().join("main.hk");
        let uri = file_uri(&path).unwrap();
        let source = concat!(
            "fn one(value: i32) -> i32 { value }\n",
            "fn two(value: i32) -> i32 { let value = value + 1;\n",
            "  let f = |value: i32| value;\n",
            "  format(\"🦀 {value}\"); value }\n",
            "// value\n",
            "enum Event { Count { value: i32 } }\n",
            "fn read(e: Event) -> i32 { match e { Event::Count { value } => value } }\n",
        );
        fs::write(&path, source).unwrap();
        let mut server = Server::new(ServerOptions::default());
        server
            .handle_request(
                "initialize",
                json!({"rootUri":file_uri(root.path()).unwrap()}),
            )
            .unwrap();
        let mut request = |method, line, column, name| {
            server.handle_request(method,json!({
            "textDocument":{"uri":uri}, "position":{"line":line,"character":column},"newName":name
        })).unwrap()
        };
        let edits = |response: Value| {
            response["changes"][&uri]
                .as_array()
                .unwrap_or_else(|| panic!("missing changes for {uri}: {response}"))
                .iter()
                .map(|edit| {
                    (
                        edit["range"]["start"]["line"].as_u64().unwrap(),
                        edit["range"]["start"]["character"].as_u64().unwrap(),
                        edit["newText"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let rename = "textDocument/rename";
        assert_eq!(
            edits(request(rename, 1, 42, "arg")),
            [(1, 7, "arg".into()), (1, 40, "arg".into())]
        );
        assert_eq!(
            edits(request(rename, 2, 24, "arg")),
            [(2, 11, "arg".into()), (2, 23, "arg".into())]
        );
        let prepare = request("textDocument/prepareRename", 3, 15, "");
        assert_eq!(
            prepare["range"],
            json!({"start":{"line":3,"character":14},"end":{"line":3,"character":19}})
        );
        assert_eq!(
            edits(request(rename, 3, 15, "café")),
            [
                (1, 32, "café".into()),
                (3, 14, "café".into()),
                (3, 24, "café".into())
            ]
        );
        assert!(request(rename, 4, 4, "arg").is_null());
        let changes = edits(request(rename, 6, 65, "item"));
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].2, "value: item");
        assert_eq!(changes[1].2, "item");
    }

    #[test]
    fn requests_and_notifications_obey_the_server_lifetime() {
        let root = tempfile::tempdir().unwrap();
        let mut server = Server::new(ServerOptions::default());
        let query = json!({"id":2,"method":"workspace/diagnostic"});
        let open = json!({"method":"textDocument/didOpen","params":{}});
        assert_eq!(server.handle(query.clone())[0]["error"]["code"], -32002);
        assert!(server.handle(open.clone()).is_empty());
        server.handle(json!({"id":1,"method":"initialize","params":{"rootUri":file_uri(root.path()).unwrap()}}));
        assert!(server.handle(query.clone())[0].get("result").is_some());
        server.handle(json!({"id":3,"method":"shutdown"}));
        assert_eq!(server.handle(query)[0]["error"]["code"], -32600);
        assert!(server.handle(open).is_empty());
        server.handle(json!({"method":"exit"}));
        assert!(server.exited);
    }

    #[test]
    fn late_cancellation_cannot_cancel_a_reused_request_id() {
        let root = tempfile::tempdir().unwrap();
        let mut server = Server::new(ServerOptions::default());
        server.handle(json!({"id":1,"method":"initialize","params":{"rootUri":file_uri(root.path()).unwrap()}}));
        let query = json!({"id":2,"method":"workspace/diagnostic"});
        assert!(server.handle(query.clone())[0].get("result").is_some());
        server.handle(json!({"method":"$/cancelRequest","params":{"id":2}}));
        assert!(server.handle(query)[0].get("result").is_some());
    }

    #[test]
    fn json_rpc_session_serves_editor_features_from_an_unsaved_revision() {
        let root = tempfile::tempdir().expect("create LSP workspace");
        let path = root.path().join("main.hk");
        fs::write(&path, "fn stale() {}\n").expect("write on-disk fixture");
        let root_uri = file_uri(root.path()).expect("encode workspace URI");
        let uri = file_uri(&path).expect("encode document URI");
        let source = "fn helper(value: i32) -> i32 { value }\nfn main() { hel }\n";
        let mut server = Server::new(ServerOptions::default());

        let initialized = server.handle(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"rootUri": root_uri}
        }));
        assert_eq!(
            initialized[0].pointer("/result/capabilities/positionEncoding"),
            Some(&json!("utf-16"))
        );

        let published = server.handle(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": "husk",
                    "version": 7,
                    "text": source
                }
            }
        }));
        assert_eq!(published[0].pointer("/params/version"), Some(&json!(7)));

        let completion = server.handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/completion",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 1, "character": 15}
            }
        }));
        assert!(
            completion[0]
                .pointer("/result/items")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item.get("label") == Some(&json!("helper")))
                })
        );

        let hover = server.handle(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/hover",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4}
            }
        }));
        assert!(
            hover[0]
                .pointer("/result/contents/value")
                .and_then(Value::as_str)
                .is_some_and(|value| value.contains("fn helper(value: i32) -> i32"))
        );

        assert_eq!(
            fs::read_to_string(&path).expect("read disk fixture"),
            "fn stale() {}\n",
            "the LSP overlay must not modify the file"
        );
    }
}
