use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Mutex},
};

use red::config::LspConfig;
use red::lsp::{
    Diagnostic, InboundMessage, LspClient, LspError, Range, ServerCapabilities, ServerRequest,
};
use serde_json::Value;

#[derive(Default)]
pub struct MockLsp;

unsafe impl Send for MockLsp {}
unsafe impl Sync for MockLsp {}

#[derive(Debug, Clone, PartialEq)]
pub enum LspEvent {
    DidOpen(String),
    DidChange(String),
    DidClose(String),
    RequestDiagnostics(String),
    Hover(String),
    GotoDefinition(String),
    FormatDocument(String, usize, bool),
    CodeAction {
        file: String,
        range: Range,
        diagnostic_count: usize,
    },
    SignatureHelp {
        file: String,
        x: usize,
        y: usize,
    },
    Rename {
        file: String,
        x: usize,
        y: usize,
        new_name: String,
    },
    DocumentSymbols(String),
    WorkspaceSymbols(String),
    References {
        file: String,
        x: usize,
        y: usize,
        include_declaration: bool,
    },
    RequestCompletion {
        uri: String,
        line: usize,
        character: usize,
        trigger_character: Option<char>,
    },
    SendRequest {
        method: String,
        params: Value,
    },
    WorkspaceEditResponse {
        id: Value,
        applied: bool,
        failure_reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedDocument {
    pub file: String,
    pub text: String,
    pub disk_text: Option<String>,
}

type InboundQueue = Arc<Mutex<VecDeque<(InboundMessage, Option<String>)>>>;

#[derive(Clone, Default)]
pub struct RecordingLsp {
    saves: Arc<Mutex<Vec<SavedDocument>>>,
    events: Arc<Mutex<Vec<LspEvent>>>,
    reconfigurations: Arc<Mutex<Vec<LspConfig>>>,
    workspace_root: Option<PathBuf>,
    capabilities: Option<ServerCapabilities>,
    instance: Arc<AtomicU64>,
    scripted: Arc<Mutex<VecDeque<(String, Value)>>>,
    responses: InboundQueue,
    last_request: Arc<Mutex<Option<red::lsp::Request>>>,
    fail_next_did_open: bool,
    fail_next_did_change: bool,
    /// Document versions as a real client numbers them: didOpen is 1 and every
    /// didChange adds one.
    versions: Arc<Mutex<std::collections::HashMap<String, i64>>>,
}

impl RecordingLsp {
    pub fn with_workspace_root(root: &Path) -> Self {
        Self {
            saves: Arc::default(),
            events: Arc::default(),
            reconfigurations: Arc::default(),
            workspace_root: Some(root.to_path_buf()),
            fail_next_did_open: false,
            fail_next_did_change: false,
            ..Self::default()
        }
    }
    pub fn with_capabilities(mut self, capabilities: Value) -> Self {
        self.capabilities = Some(serde_json::from_value(capabilities).unwrap());
        self.instance.store(1, Ordering::SeqCst);
        self
    }

    pub fn queue_result(&self, method: &str, result: Value) {
        self.scripted
            .lock()
            .unwrap()
            .push_back((method.to_string(), result));
    }

    pub fn queue_message(&self, message: InboundMessage) {
        let method = match &message {
            InboundMessage::Message(response) => response
                .request
                .as_ref()
                .map(|request| request.method.clone()),
            _ => None,
        };
        self.responses.lock().unwrap().push_back((message, method));
    }

    pub fn reply_to_last(&self, result: Value) {
        let request = self.last_request.lock().unwrap().clone().unwrap();
        self.queue_message(InboundMessage::Message(red::lsp::ResponseMessage {
            id: request.id,
            result,
            request: Some(request),
        }));
    }

    pub fn fail_last(&self, message: &str) {
        let request = self.last_request.lock().unwrap().clone().unwrap();
        self.responses.lock().unwrap().push_back((
            InboundMessage::RequestError {
                id: request.id,
                error: red::lsp::LspError::ServerError(message.to_string()),
            },
            Some(request.method),
        ));
    }

    pub fn restart(&self) {
        self.instance.fetch_add(1, Ordering::SeqCst);
    }

    pub fn saves(&self) -> Arc<Mutex<Vec<SavedDocument>>> {
        Arc::clone(&self.saves)
    }

    pub fn events(&self) -> Arc<Mutex<Vec<LspEvent>>> {
        Arc::clone(&self.events)
    }

    pub fn reconfigurations(&self) -> Arc<Mutex<Vec<LspConfig>>> {
        Arc::clone(&self.reconfigurations)
    }

    pub fn failing_next_did_open() -> Self {
        Self {
            fail_next_did_open: true,
            ..Self::default()
        }
    }

    pub fn failing_next_did_change() -> Self {
        Self {
            fail_next_did_change: true,
            ..Self::default()
        }
    }

    fn record(&self, event: LspEvent) {
        self.events.lock().unwrap().push(event);
    }
}

#[async_trait::async_trait]
impl LspClient for MockLsp {
    async fn initialize(&mut self) -> Result<(), LspError> {
        Ok(())
    }

    async fn did_open(&mut self, _file: &str, _contents: &str) -> Result<(), LspError> {
        Ok(())
    }

    async fn did_change(&mut self, _file: &str, _contents: String) -> Result<(), LspError> {
        Ok(())
    }

    async fn hover(&mut self, _file: &str, _x: usize, _y: usize) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn goto_definition(
        &mut self,
        _file: &str,
        _x: usize,
        _y: usize,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn completion(&mut self, _file: &str, _x: usize, _y: usize) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn format_document(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn format_document_with_options(
        &mut self,
        file: &str,
        _tab_size: usize,
        _insert_spaces: bool,
    ) -> Result<i64, LspError> {
        self.format_document(file).await
    }

    async fn document_symbols(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn code_action(
        &mut self,
        _file: &str,
        _range: Range,
        _diagnostics: Vec<Diagnostic>,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn signature_help(&mut self, _file: &str, _x: usize, _y: usize) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn rename(
        &mut self,
        _file: &str,
        _x: usize,
        _y: usize,
        _new_name: &str,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn document_highlight(
        &mut self,
        _file: &str,
        _x: usize,
        _y: usize,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn document_link(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn document_color(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn folding_range(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn workspace_symbol(&mut self, _query: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn references(
        &mut self,
        _file: &str,
        _x: usize,
        _y: usize,
        _include_declaration: bool,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn call_hierarchy_prepare(
        &mut self,
        _file: &str,
        _x: usize,
        _y: usize,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn semantic_tokens_full(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn inlay_hint(&mut self, _file: &str, _range: Range) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn send_request(
        &mut self,
        _method: &str,
        _params: Value,
        _: bool,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn send_notification(
        &mut self,
        _method: &str,
        _params: Value,
        _: bool,
    ) -> Result<(), LspError> {
        Ok(())
    }

    async fn request_completion(
        &mut self,
        _file_uri: &str,
        _line: usize,
        _character: usize,
        _trigger_character: Option<char>,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn recv_response(
        &mut self,
    ) -> Result<Option<(InboundMessage, Option<String>)>, LspError> {
        Ok(None)
    }

    fn get_server_capabilities(&self) -> Option<&ServerCapabilities> {
        None
    }

    async fn request_diagnostics(&mut self, _file: &str) -> Result<Option<i64>, LspError> {
        Ok(None)
    }

    async fn will_save(&mut self, _file: &str) -> Result<(), LspError> {
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), LspError> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl LspClient for RecordingLsp {
    fn document_version(&self, file: &str) -> Option<i64> {
        self.versions.lock().unwrap().get(file).copied()
    }

    async fn reconfigure(&mut self, config: LspConfig) -> Result<Vec<String>, LspError> {
        self.reconfigurations.lock().unwrap().push(config);
        Ok(Vec::new())
    }

    async fn initialize(&mut self) -> Result<(), LspError> {
        Ok(())
    }

    async fn did_open(&mut self, file: &str, _contents: &str) -> Result<(), LspError> {
        self.record(LspEvent::DidOpen(file.to_string()));
        self.versions.lock().unwrap().insert(file.to_string(), 1);
        if self.fail_next_did_open {
            self.fail_next_did_open = false;
            return Err(LspError::ServerError(
                "injected didOpen failure".to_string(),
            ));
        }
        Ok(())
    }

    async fn did_change(&mut self, file: &str, _contents: String) -> Result<(), LspError> {
        self.record(LspEvent::DidChange(file.to_string()));
        *self
            .versions
            .lock()
            .unwrap()
            .entry(file.to_string())
            .or_default() += 1;
        if self.fail_next_did_change {
            self.fail_next_did_change = false;
            return Err(LspError::ServerError(
                "injected didChange failure".to_string(),
            ));
        }
        Ok(())
    }

    async fn did_save(&mut self, file: &str, contents: &str) -> Result<(), LspError> {
        self.saves.lock().unwrap().push(SavedDocument {
            file: file.to_string(),
            text: contents.to_string(),
            disk_text: std::fs::read_to_string(file).ok(),
        });
        Ok(())
    }

    async fn did_close(&mut self, file: &str) -> Result<(), LspError> {
        self.record(LspEvent::DidClose(file.to_string()));
        Ok(())
    }

    async fn hover(&mut self, file: &str, _x: usize, _y: usize) -> Result<i64, LspError> {
        self.record(LspEvent::Hover(file.to_string()));
        Ok(0)
    }

    async fn goto_definition(&mut self, file: &str, _x: usize, _y: usize) -> Result<i64, LspError> {
        self.record(LspEvent::GotoDefinition(file.to_string()));
        Ok(0)
    }

    async fn completion(&mut self, _file: &str, _x: usize, _y: usize) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn format_document(&mut self, file: &str) -> Result<i64, LspError> {
        self.format_document_with_options(file, 4, true).await
    }

    async fn format_document_with_options(
        &mut self,
        file: &str,
        tab_size: usize,
        insert_spaces: bool,
    ) -> Result<i64, LspError> {
        self.record(LspEvent::FormatDocument(
            file.to_string(),
            tab_size,
            insert_spaces,
        ));
        Ok(45)
    }

    async fn document_symbols(&mut self, file: &str) -> Result<i64, LspError> {
        self.record(LspEvent::DocumentSymbols(file.to_string()));
        if self.capabilities.is_none() {
            return Ok(42);
        }
        // Left pending until the test calls `reply_to_last` or `fail_last`.
        let uri = red::buffer::Buffer::new(Some(file.to_string()), String::new()).uri();
        let params = serde_json::json!({ "textDocument": { "uri": uri.unwrap() } });
        let request = red::lsp::Request::new("textDocument/documentSymbol", params);
        let id = request.id;
        *self.last_request.lock().unwrap() = Some(request);
        Ok(id)
    }

    async fn code_action(
        &mut self,
        file: &str,
        range: Range,
        diagnostics: Vec<Diagnostic>,
    ) -> Result<i64, LspError> {
        self.record(LspEvent::CodeAction {
            file: file.to_string(),
            range,
            diagnostic_count: diagnostics.len(),
        });
        Ok(46)
    }

    async fn signature_help(&mut self, file: &str, x: usize, y: usize) -> Result<i64, LspError> {
        self.record(LspEvent::SignatureHelp {
            file: file.to_string(),
            x,
            y,
        });
        Ok(47)
    }

    async fn rename(
        &mut self,
        file: &str,
        x: usize,
        y: usize,
        new_name: &str,
    ) -> Result<i64, LspError> {
        self.record(LspEvent::Rename {
            file: file.to_string(),
            x,
            y,
            new_name: new_name.to_string(),
        });
        Ok(48)
    }

    async fn document_link(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn document_color(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn folding_range(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn workspace_symbol(&mut self, query: &str) -> Result<i64, LspError> {
        self.record(LspEvent::WorkspaceSymbols(query.to_string()));
        Ok(43)
    }

    async fn references(
        &mut self,
        file: &str,
        x: usize,
        y: usize,
        include_declaration: bool,
    ) -> Result<i64, LspError> {
        self.record(LspEvent::References {
            file: file.to_string(),
            x,
            y,
            include_declaration,
        });
        Ok(44)
    }

    async fn call_hierarchy_prepare(
        &mut self,
        _file: &str,
        _x: usize,
        _y: usize,
    ) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn semantic_tokens_full(&mut self, _file: &str) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn inlay_hint(&mut self, _file: &str, _range: Range) -> Result<i64, LspError> {
        Ok(0)
    }

    async fn send_request(
        &mut self,
        method: &str,
        params: Value,
        _: bool,
    ) -> Result<i64, LspError> {
        self.record(LspEvent::SendRequest {
            method: method.to_string(),
            params: params.clone(),
        });
        if self.capabilities.is_none() {
            return Ok(0);
        }
        let request = red::lsp::Request::new(method, params);
        let id = request.id;
        *self.last_request.lock().unwrap() = Some(request.clone());
        let mut scripted = self.scripted.lock().unwrap();
        if let Some(index) = scripted.iter().position(|(name, _)| name == method) {
            let (_, result) = scripted.remove(index).unwrap();
            self.responses.lock().unwrap().push_back((
                InboundMessage::Message(red::lsp::ResponseMessage {
                    id,
                    result,
                    request: Some(request),
                }),
                Some(method.to_string()),
            ));
        }
        Ok(id)
    }

    async fn send_notification(
        &mut self,
        _method: &str,
        _params: Value,
        _: bool,
    ) -> Result<(), LspError> {
        Ok(())
    }

    async fn request_completion(
        &mut self,
        file_uri: &str,
        line: usize,
        character: usize,
        trigger_character: Option<char>,
    ) -> Result<i64, LspError> {
        self.record(LspEvent::RequestCompletion {
            uri: file_uri.to_string(),
            line,
            character,
            trigger_character,
        });
        Ok(0)
    }

    async fn recv_response(
        &mut self,
    ) -> Result<Option<(InboundMessage, Option<String>)>, LspError> {
        Ok(self.responses.lock().unwrap().pop_front())
    }

    fn supports_range_formatting(&self, _file: &str) -> bool {
        use red::lsp::types::DocumentRangeFormattingProviderCapability::{Options, Simple};
        matches!(
            self.capabilities
                .as_ref()
                .and_then(|cap| cap.document_range_formatting_provider.as_ref()),
            Some(Simple(true) | Options(_))
        )
    }

    fn get_server_capabilities(&self) -> Option<&ServerCapabilities> {
        self.capabilities.as_ref()
    }

    fn server_instance_for_file(&self, _file: &str) -> Option<u64> {
        self.capabilities
            .as_ref()
            .map(|_| self.instance.load(Ordering::SeqCst))
    }

    fn workspace_root_for_file(&self, _file: &str) -> Option<PathBuf> {
        self.workspace_root.clone()
    }

    fn workspace_root_for_request(&self, _request: &ServerRequest) -> Option<PathBuf> {
        self.workspace_root.clone()
    }

    async fn respond_workspace_edit(
        &mut self,
        request: &ServerRequest,
        applied: bool,
        failure_reason: Option<&str>,
    ) -> Result<(), LspError> {
        self.record(LspEvent::WorkspaceEditResponse {
            id: request.id.clone(),
            applied,
            failure_reason: failure_reason.map(ToString::to_string),
        });
        Ok(())
    }

    async fn request_diagnostics(&mut self, file: &str) -> Result<Option<i64>, LspError> {
        self.record(LspEvent::RequestDiagnostics(file.to_string()));
        Ok(None)
    }

    async fn will_save(&mut self, _file: &str) -> Result<(), LspError> {
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<(), LspError> {
        Ok(())
    }
}
