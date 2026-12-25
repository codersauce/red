//! Foreground and deferred saves of editor documents.
//!
//! Formatting may temporarily open a Save As destination for the language
//! server. The pending edit owns its continuation and its original filename.
//! A successful write retires earlier saves of the same buffer.

use super::*;

#[derive(Default)]
struct SavePlan {
    warning: Option<String>,
    using_lsp: bool,
}

struct SaveIdentity {
    rollback_file: Option<String>,
    uri_to_sync: Option<String>,
}

enum FormatOnSaveRequest {
    Pending,
    Save { warning: Option<String> },
    Cancelled,
}

enum ExternalFormatOutcome {
    NotConfigured,
    Unavailable { name: String },
    Unchanged { name: String },
    Applied { name: String },
}

struct ExternalFormatOnSave {
    use_lsp: bool,
    warning: Option<String>,
    changed: bool,
}

/// How the message starts when a formatter found nothing to do.
/// The name of a language server's formatting in the undo history.
pub(super) const FORMAT_LABEL: &str = "format document";
pub(super) const ALREADY_FORMATTED: &str = "already formatted";

impl PendingLspEdit {
    fn is_save_as(&self) -> bool {
        self.save
            .as_ref()
            .is_some_and(|save| save.save_as.is_some())
    }

    fn complete(self, warning: Option<String>) -> Option<Action> {
        let save = self.save?;
        Some(Action::CompleteLspFormatSave {
            buffer_id: self.buffer_id,
            uri: self.uri,
            save_as: save.save_as,
            previous_file: save.previous_file,
            warning,
        })
    }

    fn rollback(self, warning: String) -> Option<Action> {
        let save = self.save?;
        save.save_as?;
        Some(Action::RestoreLspFormatSave {
            buffer_id: self.buffer_id,
            uri: self.uri,
            previous_file: save.previous_file,
            warning,
        })
    }
}

impl Editor {
    pub(super) fn formatting_action(&mut self, response: &ResponseMessage) -> Option<Action> {
        let pending = self.pending_lsp_edit_requests.remove(&response.id)?;
        if !self.pending_lsp_edit_is_current(&pending) {
            let warning = if pending.is_save_as() {
                "format response is stale; Save As cancelled".to_string()
            } else {
                "format response is stale; buffer changed".to_string()
            };
            self.set_legacy_message(Some(warning.clone()));
            return pending.rollback(warning);
        }
        let edits =
            match serde_json::from_value::<Option<Vec<LspTextEdit>>>(response.result.clone()) {
                Ok(edits) => edits.unwrap_or_default(),
                Err(error) => {
                    let warning = if pending.is_save_as() {
                        format!("invalid LSP formatting response; Save As cancelled: {error}")
                    } else {
                        format!("invalid LSP formatting response: {error}")
                    };
                    self.set_legacy_message(Some(warning.clone()));
                    return pending.rollback(warning);
                }
            };
        if edits.is_empty() {
            return pending.complete(None);
        }
        if let Some(error) = pending.save.as_ref().and_then(|_| {
            let contents = self
                .buffer_manager
                .iter()
                .find(|buffer| buffer.id() == pending.buffer_id)?
                .contents();
            crate::lsp::apply_text_edits(&contents, &edits).err()
        }) {
            let save = pending.save.as_ref()?;
            if save.save_as.is_none() && save.retry_invalid_edits {
                let save = pending.save?;
                return Some(Action::RetryLspFormatSave {
                    buffer_id: pending.buffer_id,
                    uri: pending.uri,
                    save_as: save.save_as,
                    previous_file: save.previous_file,
                });
            }
            let warning = if save.save_as.is_some() {
                format!("invalid LSP formatting edits; Save As cancelled: {error}")
            } else {
                format!("format-on-save unavailable; saved unformatted: invalid LSP formatting edits: {error}")
            };
            self.set_legacy_message(Some(warning.clone()));
            return if pending.is_save_as() {
                pending.rollback(warning)
            } else {
                pending.complete(Some(warning))
            };
        }
        let save = pending.save;
        let uri = pending.uri.clone();
        let previous_file = save.as_ref().and_then(|save| save.previous_file.clone());
        Some(
            self.workspace_edit_action(
                vec![LspWorkspaceEditOperation::Document {
                    edit: LspDocumentEdit {
                        uri: uri.clone(),
                        version: None,
                        edits,
                    },
                }],
                vec![(uri.clone(), pending.revision)],
                None,
                FORMAT_LABEL.to_string(),
                None,
                save.as_ref().map(|_| uri),
                save.and_then(|save| save.save_as),
                previous_file,
                response
                    .request
                    .as_ref()
                    .and_then(|request| request.source.clone()),
            ),
        )
    }

    pub(super) fn failed_format_request(
        &mut self,
        pending: PendingLspEdit,
        error: impl std::fmt::Display,
    ) -> Option<Action> {
        pending.save.as_ref()?;
        if self.pending_lsp_edit_is_current(&pending) {
            return pending.complete(Some(format_fallback("response", error)));
        }
        if pending.is_save_as() {
            let warning = format!("format response is stale; Save As cancelled: {error}");
            self.set_legacy_message(Some(warning.clone()));
            return pending.rollback(warning);
        }
        None
    }

    pub(super) async fn complete_lsp_format_save(
        &mut self,
        buffer_id: BufferId,
        uri: &str,
        save_as: Option<&str>,
        previous_file: Option<String>,
        warning: Option<&str>,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(index) = self.lsp_document_index(buffer_id, uri) else {
            self.cancel_missing_format_save(buffer_id);
            return Ok(());
        };
        let original = Some(SaveIdentity {
            uri_to_sync: Some(uri.to_owned()),
            rollback_file: previous_file,
        });
        let plan = SavePlan {
            using_lsp: save_as.is_some(),
            warning: warning.map(str::to_owned),
        };
        let result = self.buffer_manager[index].write(save_as, false);
        self.finish_save(index, result, original, plan, runtime)
            .await?;
        self.check_bounds();
        self.sync_inline_change_summaries();
        Ok(())
    }

    fn cancel_missing_format_save(&mut self, id: BufferId) {
        self.finish_deferred_quit(id, false);
        self.set_legacy_message(Some(
            "formatted buffer is no longer open; save cancelled".to_string(),
        ));
    }

    pub(super) async fn retry_lsp_format_save(
        &mut self,
        buffer_id: BufferId,
        uri: &str,
        save_as: Option<String>,
        previous_file: Option<String>,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(index) = self.lsp_document_index(buffer_id, uri) else {
            self.cancel_missing_format_save(buffer_id);
            return Ok(());
        };
        let file = self.buffer_manager[index].file.clone();
        let revision = self.buffer_manager[index].revision();
        let indentation = self.indentation_for_buffer_index(index);
        let request = match file {
            Some(file) => {
                self.lsp
                    .format_document_with_options(
                        &file,
                        indentation.shift_width,
                        indentation.expand_tab,
                    )
                    .await
            }
            None => Ok(0),
        };
        match request {
            Ok(request_id) if request_id > 0 => {
                self.pending_lsp_edit_requests.insert(
                    request_id,
                    PendingLspEdit::new(buffer_id, revision, uri.to_string()).with_save(
                        PendingLspFormatSave {
                            save_as,
                            previous_file,
                            retry_invalid_edits: false,
                        },
                    ),
                );
            }
            result => {
                let warning = result.err().map_or_else(
                    || "format-on-save unavailable; saved unformatted after a stale formatting response".to_string(),
                    |error| format!("format-on-save unavailable; saved unformatted: {error}"),
                );
                self.complete_lsp_format_save(
                    buffer_id,
                    uri,
                    save_as.as_deref(),
                    previous_file,
                    Some(&warning),
                    runtime,
                )
                .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn restore_lsp_format_save_identity(
        &mut self,
        buffer_id: BufferId,
        target_uri: &str,
        previous_file: Option<String>,
    ) {
        let Some(index) = self.lsp_document_index(buffer_id, target_uri) else {
            return;
        };
        self.buffer_manager[index].file = previous_file;
        if let Err(error) = self
            .sync_lsp_document_identity(Some(target_uri), index)
            .await
        {
            log!(
                "{}",
                json!({
                    "event": "lsp_format_on_save_restore_failed",
                    "level": "warn",
                    "service": "red",
                    "stage": "sync_document_identity",
                    "error": error.to_string(),
                })
            );
        }
    }

    pub(super) async fn complete_failed_format_save(
        &mut self,
        uri: Option<&str>,
        save_as: Option<&str>,
        previous_file: Option<String>,
        reason: &str,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(uri) = uri else {
            return Ok(());
        };
        let Some(buffer_id) = self.buffer_manager.iter().find_map(|buffer| {
            (buffer.uri().ok().flatten().as_deref() == Some(uri)).then_some(buffer.id())
        }) else {
            return Ok(());
        };
        let warning = format_fallback("apply", reason);
        self.complete_lsp_format_save(
            buffer_id,
            uri,
            save_as,
            previous_file,
            Some(&warning),
            runtime,
        )
        .await
    }

    fn check_save_destination(&mut self, new_file_name: &str) -> anyhow::Result<bool> {
        let target_path = normalized_file_path(new_file_name)?;
        let active_index = self.buffer_manager.active_index();
        if let Some(open_path) = self
            .buffer_manager
            .iter()
            .enumerate()
            .filter(|(index, buffer)| {
                *index != active_index && !self.scratch_buffers.contains_key(&buffer.id())
            })
            .find_map(|(_, buffer)| {
                let open_path = buffer.file.as_deref()?;
                same_file_path(Path::new(open_path), &target_path).then_some(open_path)
            })
        {
            self.set_legacy_message(Some(format!(
                "Save As cancelled; destination is already open in another buffer: {open_path}"
            )));
            return Ok(false);
        }
        Ok(true)
    }

    #[inline(never)]
    pub(super) fn format_document_action<'a>(
        &'a mut self,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(self.format_document_action_impl(buffer, runtime))
    }

    pub(super) async fn request_format_on_paste(&mut self, before: &str) {
        if !self.config.formatting.on_paste
            || !self.config.lsp.enabled
            || self.config.formatting.provider == FormattingProvider::External
        {
            return;
        }
        let Some(file) = self.current_buffer().file.clone() else {
            return;
        };
        let after = self.current_buffer().contents();
        let Some((start, end)) = changed_char_range(before, &after) else {
            return;
        };
        if let Err(error) = self.ensure_current_buffer_lsp_opened().await {
            log!("could not open LSP document for paste formatting: {error}");
            return;
        }
        if self.lsp.server_capabilities_for_file(&file).is_some()
            && !self.lsp.supports_range_formatting(&file)
        {
            return;
        }
        let source = self.current_buffer();
        let range = Range {
            start: source.position_to_lsp(source.char_idx_to_position(start)),
            end: source.position_to_lsp(source.char_idx_to_position(end)),
        };
        let Some(uri) = source.uri().ok().flatten() else {
            return;
        };
        let pending = PendingLspEdit::new(source.id(), source.revision(), uri);
        let indentation = self.indentation();
        match self
            .lsp
            .format_range_with_options(
                &file,
                range,
                indentation.shift_width,
                indentation.expand_tab,
            )
            .await
        {
            Ok(request_id) if request_id > 0 => {
                self.pending_lsp_paste_formats.insert(request_id, pending);
            }
            Ok(_) => {}
            Err(error) => log!("paste formatting request failed: {error}"),
        }
    }

    async fn format_document_action_impl(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(file) = self.current_buffer().file.clone() else {
            return Ok(());
        };
        let provider = self.config.formatting.provider;
        if provider != FormattingProvider::Lsp {
            match self
                .format_current_buffer_with_external(&file, runtime)
                .await
            {
                Ok(ExternalFormatOutcome::Applied { name }) => {
                    self.set_quiet_message(Some(format!("formatted with {name}")));
                    self.render(buffer)?;
                    return Ok(());
                }
                Ok(ExternalFormatOutcome::Unchanged { name }) => {
                    self.set_quiet_message(Some(format!("{ALREADY_FORMATTED} with {name}")));
                    return Ok(());
                }
                Ok(ExternalFormatOutcome::Unavailable { name })
                    if provider == FormattingProvider::External =>
                {
                    self.set_legacy_message(Some(format!(
                        "formatter {name} is not installed or not executable"
                    )));
                    return Ok(());
                }
                Ok(ExternalFormatOutcome::NotConfigured)
                    if provider == FormattingProvider::External =>
                {
                    self.set_legacy_message(Some(
                        "no external formatter is configured for this language".to_string(),
                    ));
                    return Ok(());
                }
                Err(error) => {
                    self.set_legacy_message(Some(error.to_string()));
                    return Ok(());
                }
                Ok(
                    ExternalFormatOutcome::Unavailable { .. }
                    | ExternalFormatOutcome::NotConfigured,
                ) => {}
            }
        }
        let Some(uri) = self.current_buffer().uri()? else {
            return Ok(());
        };
        let pending = PendingLspEdit::new(
            self.current_buffer().id(),
            self.current_buffer().revision(),
            uri,
        );
        self.ensure_current_buffer_lsp_opened().await?;
        let indentation = self.indentation();
        let request_id = self
            .lsp
            .format_document_with_options(&file, indentation.shift_width, indentation.expand_tab)
            .await?;
        if request_id > 0 {
            self.pending_lsp_edit_requests.insert(request_id, pending);
        } else {
            self.set_legacy_message(Some(
                "no language server is available for this file".to_string(),
            ));
        }
        Ok(())
    }

    pub(super) fn should_trim_trailing_whitespace_before_format(&self, file: Option<&str>) -> bool {
        if !self.config.formatting.trim_trailing_whitespace {
            return false;
        }
        let language = file
            .and_then(|file| self.highlighter.language_id_for_file(Some(file)))
            .map(str::to_string)
            .or_else(|| self.current_language_id());
        !language.is_some_and(|language| {
            self.config
                .formatting
                .trim_trailing_whitespace_exclude
                .iter()
                .any(|excluded| excluded.eq_ignore_ascii_case(&language))
        })
    }

    async fn trim_trailing_whitespace_before_format(
        &mut self,
        file: Option<&str>,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        if !self.should_trim_trailing_whitespace_before_format(file) {
            return Ok(false);
        }
        let contents = self.current_buffer().contents();
        let Some(trimmed) = trim_trailing_horizontal_whitespace(&contents) else {
            return Ok(false);
        };
        let end = self.current_buffer().char_idx_to_position(usize::MAX);
        self.begin_transaction_with_origin(
            "trim trailing whitespace",
            EditOrigin::Formatter {
                name: "trailing whitespace".to_string(),
            },
        );
        self.replace_range(TextRange::new(TextPosition::new(0, 0), end), &trimmed);
        self.check_bounds();
        self.refresh_cursor_goal();
        self.commit_transaction(self.cursor_snapshot());
        self.notify_change(runtime).await?;
        Ok(true)
    }

    pub(super) fn formatter_definition_for_file(
        &self,
        file: &str,
    ) -> Option<&LanguageFormatterConfig> {
        let language = self.highlighter.tool_language_for_file(file).or_else(|| {
            match self.current_buffer().syntax_selection() {
                SyntaxSelection::Language(id) => Some(id.as_str()),
                _ => {
                    let line = self.current_buffer().line_prefix_contents(0, 513);
                    (line.chars().count() <= 512)
                        .then(|| self.highlighter.tool_language_for_shebang(&line))
                        .flatten()
                }
            }
        })?;
        crate::language_tools::effective_formatter(
            &self.config,
            language,
            Some(std::path::Path::new(file)),
        )
    }

    fn formatter_for_file(&self, file: &str) -> Option<LanguageFormatterConfig> {
        self.formatter_definition_for_file(file).cloned()
    }

    async fn format_current_buffer_with_external(
        &mut self,
        file: &str,
        runtime: &mut Runtime,
    ) -> anyhow::Result<ExternalFormatOutcome> {
        let Some(definition) = self.formatter_for_file(file) else {
            return Ok(ExternalFormatOutcome::NotConfigured);
        };
        let name = if definition.name.trim().is_empty() {
            definition.command.clone()
        } else {
            definition.name.clone()
        };
        let file_path = expand_user_path(file)?;
        let revision = self.current_buffer().revision();
        let contents = self.current_buffer().contents();
        let Some(formatted) =
            crate::formatter::format_document(&definition, &file_path, &contents).await?
        else {
            if self.config.formatting.provider == FormattingProvider::External {
                self.report_issue(format!("formatter:{name}"), format!("Formatter {name} is unavailable. Install its executable or change the configured formatter, then retry formatting."));
            }
            return Ok(ExternalFormatOutcome::Unavailable { name });
        };
        anyhow::ensure!(
            self.current_buffer().revision() == revision,
            "formatter result is stale because the document changed"
        );
        self.resolve_issue(
            &crate::notification::NotificationSource::Editor,
            &format!("formatter:{}", formatted.name),
        );
        if formatted.contents == contents {
            return Ok(ExternalFormatOutcome::Unchanged {
                name: formatted.name,
            });
        }

        let end = self.current_buffer().char_idx_to_position(usize::MAX);
        self.begin_transaction_with_origin(
            format!("format with {}", formatted.name),
            EditOrigin::Formatter {
                name: formatted.name.clone(),
            },
        );
        self.replace_range(
            TextRange::new(TextPosition::new(0, 0), end),
            &formatted.contents,
        );
        self.check_bounds();
        self.refresh_cursor_goal();
        self.commit_transaction(self.cursor_snapshot());
        self.notify_change(runtime).await?;
        Ok(ExternalFormatOutcome::Applied {
            name: formatted.name,
        })
    }

    async fn external_format_on_save(
        &mut self,
        file: Option<&str>,
        runtime: &mut Runtime,
    ) -> ExternalFormatOnSave {
        let provider = self.config.formatting.provider;
        let outcome = match file {
            Some(file) => {
                self.format_current_buffer_with_external(file, runtime)
                    .await
            }
            None => Ok(ExternalFormatOutcome::NotConfigured),
        };
        match outcome {
            Ok(ExternalFormatOutcome::Applied { .. }) => ExternalFormatOnSave {
                use_lsp: false,
                warning: None,
                changed: true,
            },
            Ok(ExternalFormatOutcome::Unchanged { .. }) => ExternalFormatOnSave {
                use_lsp: false,
                warning: None,
                changed: false,
            },
            Ok(ExternalFormatOutcome::Unavailable { name }) => {
                if provider == FormattingProvider::Auto {
                    ExternalFormatOnSave {
                        use_lsp: true,
                        warning: None,
                        changed: false,
                    }
                } else {
                    ExternalFormatOnSave {
                        use_lsp: false,
                        warning: Some(format!(
                            "format-on-save unavailable; saved unformatted: formatter {name} is not installed or not executable"
                        )),
                        changed: false,
                    }
                }
            }
            Ok(ExternalFormatOutcome::NotConfigured) => {
                if provider == FormattingProvider::Auto {
                    ExternalFormatOnSave {
                        use_lsp: true,
                        warning: None,
                        changed: false,
                    }
                } else {
                    ExternalFormatOnSave {
                        use_lsp: false,
                        warning: Some(
                            "format-on-save unavailable; saved unformatted: no external formatter is configured for this language"
                                .to_string(),
                        ),
                        changed: false,
                    }
                }
            }
            Err(error) => ExternalFormatOnSave {
                use_lsp: false,
                warning: Some(format!(
                    "format-on-save unavailable; saved unformatted: {error}"
                )),
                changed: false,
            },
        }
    }

    async fn request_format_on_save(
        &mut self,
        save_as: Option<String>,
    ) -> anyhow::Result<FormatOnSaveRequest> {
        let buffer_id = self.current_buffer().id();
        if self.has_pending_format_save(buffer_id) {
            self.set_legacy_message(Some(
                "format-on-save is already pending for this buffer".to_string(),
            ));
            return Ok(FormatOnSaveRequest::Pending);
        }
        let previous_uri = self.current_buffer().uri()?;
        let previous_file = self.current_buffer().file.clone();
        let file = match save_as.as_deref() {
            Some(save_as) => {
                let file = expand_user_path(save_as)?.to_string_lossy().into_owned();
                // A managed scratch buffer can still occupy an LSP document URI.
                let target = normalized_file_path(save_as)?;
                if self.buffer_manager.iter().any(|b| {
                    self.scratch_buffers.contains_key(&b.id())
                        && b.file.as_deref().is_some_and(|path| {
                            normalized_file_path(path).is_ok_and(|path| path == target)
                        })
                }) {
                    self.set_legacy_message(Some(format!(
                        "Save As cancelled; destination is already open in another buffer: {}",
                        target.display()
                    )));
                    return Ok(FormatOnSaveRequest::Cancelled);
                }
                self.current_buffer_mut().file = Some(file.clone());
                file
            }
            None => {
                let Some(file) = self.current_buffer().file.clone() else {
                    return Ok(FormatOnSaveRequest::Save { warning: None });
                };
                file
            }
        };
        let uri = match self.current_buffer().uri() {
            Ok(Some(uri)) => uri,
            Ok(None) => {
                if save_as.is_some() {
                    self.current_buffer_mut().file = previous_file;
                }
                return Ok(FormatOnSaveRequest::Save { warning: None });
            }
            Err(error) => {
                if save_as.is_some() {
                    self.current_buffer_mut().file = previous_file;
                }
                return Err(error);
            }
        };
        let pending = PendingLspEdit::new(buffer_id, self.current_buffer().revision(), uri);
        let open_result = if save_as.is_some() {
            self.sync_lsp_document_identity(
                previous_uri.as_deref(),
                self.buffer_manager.active_index(),
            )
            .await
        } else {
            self.ensure_current_buffer_lsp_opened().await
        };
        if let Err(error) = open_result {
            if formatter_unavailable(&error) {
                let stage = if save_as.is_some() {
                    "sync_document_identity"
                } else {
                    "did_open"
                };
                return Ok(FormatOnSaveRequest::Save {
                    warning: Some(format_fallback(stage, &error)),
                });
            }
            if save_as.is_some() {
                self.restore_lsp_format_save_identity(buffer_id, &pending.uri, previous_file)
                    .await;
            }
            return Err(error);
        }
        if self.lsp.server_capabilities_for_file(&file).is_some()
            && !self.lsp.supports_document_formatting(&file)
        {
            return Ok(FormatOnSaveRequest::Save { warning: None });
        }
        let indentation = self.indentation();
        let request = self
            .lsp
            .format_document_with_options(&file, indentation.shift_width, indentation.expand_tab)
            .await;
        let request_id = match request {
            Ok(request_id) => request_id,
            Err(
                error @ (crate::lsp::LspError::ProtocolError(_)
                | crate::lsp::LspError::RequestTimeout(_)
                | crate::lsp::LspError::ServerRestarted),
            ) => {
                let message = format_fallback("request", &error);
                return Ok(FormatOnSaveRequest::Save {
                    warning: Some(message),
                });
            }
            Err(error) => {
                if save_as.is_some() {
                    self.restore_lsp_format_save_identity(buffer_id, &pending.uri, previous_file)
                        .await;
                }
                return Err(error.into());
            }
        };
        if request_id == 0 {
            return Ok(FormatOnSaveRequest::Save { warning: None });
        }
        self.pending_lsp_edit_requests.insert(
            request_id,
            pending.with_save(PendingLspFormatSave {
                save_as,
                previous_file,
                retry_invalid_edits: true,
            }),
        );
        Ok(FormatOnSaveRequest::Pending)
    }
    /// A failed LSP notification must not turn a successful disk write into a failed save.
    pub(super) async fn notify_lsp_saved(&mut self, index: usize) {
        let Some(file) = self.buffer_manager[index].file.clone() else {
            return;
        };
        let contents = self.buffer_manager[index].contents();
        if let Err(error) = self.lsp.did_save(&file, &contents).await {
            log!("[lsp] saved {file}, but didSave failed: {error}");
            self.set_notification_message(
                Severity::Warning,
                Some(format!("file saved, but LSP notification failed: {error}")),
            );
        }
    }

    pub(super) fn committed_write(&mut self, index: usize) {
        let buffer = &self.buffer_manager[index];
        let id = buffer.id();
        if let Some(path) = buffer.file.as_deref() {
            self.tree_paths.file_saved(Path::new(path));
            self.file_picker_cache.file_saved(Path::new(path));
        }
        self.pending_lsp_edit_requests
            .retain(|_, edit| edit.buffer_id != id || edit.save.is_none());
        self.resolve_external_file_notification(id);
        self.resolve_buffer_issues(id);
        self.finish_deferred_quit(id, true);
    }

    pub(super) async fn notify_plugin_saved(
        &mut self,
        index: usize,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let buffer = &self.buffer_manager[index];
        let payload = json!({"file":buffer.file, "buffer_index":index,"document_id":buffer.id()});
        self.plugin_registry
            .notify(runtime, "file:saved", payload)
            .await
    }

    pub(super) fn lsp_document_index(&self, id: BufferId, uri: &str) -> Option<usize> {
        self.buffer_manager
            .iter()
            .position(|b| b.id() == id && b.uri().ok().flatten().as_deref() == Some(uri))
    }

    #[inline(never)]
    pub(super) fn save_action<'a>(
        &'a mut self,
        target: Option<&'a str>,
        force: bool,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> BoxFuture<'a, anyhow::Result<bool>> {
        Box::pin(self.save_action_impl(target, force, buffer, runtime))
    }

    async fn save_action_impl(
        &mut self,
        target: Option<&str>,
        force: bool,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        if let Some(commands) = self.scratch_buffers.get(&self.current_buffer().id()) {
            if target.is_some() {
                self.set_legacy_message(Some(
                    "Scratch buffers cannot be written to disk; use :w to submit".to_string(),
                ));
                return Ok(false);
            }
            if let Some(command) = commands.submit.clone() {
                self.execute_plugin_command(buffer, runtime, &command)
                    .await?;
                return Ok(false);
            }
        }

        let index = self.buffer_manager.active_index();
        let original = if let Some(path) = target {
            // The name can be one that Red can't resolve, or the current folder is gone.
            let identity = self.check_save_destination(path).and_then(|free| {
                Ok(free.then_some(SaveIdentity {
                    rollback_file: self.current_buffer().file.clone(),
                    uri_to_sync: self.current_buffer().uri()?,
                }))
            });
            match identity {
                Ok(Some(identity)) => Some(identity),
                Ok(None) => return Ok(false),
                Err(error) => return self.abandon_save(index, &error, buffer),
            }
        } else {
            None
        };

        let resume = self.pause_edit_transaction();
        let prepared = self.prepare_save(target, force, buffer, runtime).await;
        let plan = match prepared {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                self.resume_insert_transaction(resume);
                return Ok(false);
            }
            Err(error) => {
                self.resume_insert_transaction(resume);
                return self.abandon_save(index, &error, buffer);
            }
        };
        let result = self.buffer_manager[index].write(target, force);
        self.resume_insert_transaction(resume);
        self.finish_save(index, result, original, plan, runtime)
            .await?;
        Ok(true)
    }

    /// Reports a save that failed before anything was written.
    fn abandon_save(
        &mut self,
        index: usize,
        error: &anyhow::Error,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<bool> {
        let id = self.buffer_manager[index].id();
        self.report_save_failure(index, error.to_string());
        self.finish_deferred_quit(id, false);
        self.render(buffer)?;
        Ok(false)
    }

    /// Saves over the version on disk that the conflict dialog showed. A newer version
    /// opens the dialog again with its own difference.
    #[inline(never)]
    pub(super) fn overwrite_reviewed_file<'a>(
        &'a mut self,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let Some((id, reviewed)) = self.reviewed_disk_version.take() else {
                return Ok(());
            };
            if id != self.current_buffer().id() {
                return Ok(());
            }
            // The dialog showed this exact text, so formatting must not change it now.
            let index = self.buffer_manager.active_index();
            let resume = self.pause_edit_transaction();
            let (result, changed_again) =
                self.buffer_manager[index].write_over(reviewed.as_deref());
            self.resume_insert_transaction(resume);
            self.finish_save(index, result, None, SavePlan::default(), runtime)
                .await?;
            if changed_again && self.open_disk_conflict_dialog(runtime).await {
                self.set_legacy_message(Some(
                    "The file changed again. Nothing was written; this is the new difference."
                        .to_string(),
                ));
            }
            self.sync_inline_change_summaries();
            self.render(buffer)
        })
    }

    async fn prepare_save(
        &mut self,
        target: Option<&str>,
        force: bool,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Option<SavePlan>> {
        if force || !self.config.formatting.on_save {
            return Ok(Some(SavePlan::default()));
        }
        let file = target
            .map(str::to_owned)
            .or_else(|| self.current_buffer().file.clone());
        if self
            .trim_trailing_whitespace_before_format(file.as_deref(), runtime)
            .await?
        {
            self.render(buffer)?;
        }
        let mut plan = SavePlan {
            warning: None,
            using_lsp: true,
        };
        if self.config.formatting.provider != FormattingProvider::Lsp {
            let external = self.external_format_on_save(file.as_deref(), runtime).await;
            plan.using_lsp = external.use_lsp;
            plan.warning = external.warning;
            if external.changed {
                self.render(buffer)?;
            }
        }
        if plan.using_lsp {
            match self
                .request_format_on_save(target.map(str::to_owned))
                .await?
            {
                FormatOnSaveRequest::Save { warning } => plan.warning = warning.or(plan.warning),
                FormatOnSaveRequest::Pending | FormatOnSaveRequest::Cancelled => return Ok(None),
            }
        }
        Ok(Some(plan))
    }

    async fn finish_save(
        &mut self,
        index: usize,
        result: anyhow::Result<String>,
        original: Option<SaveIdentity>,
        plan: SavePlan,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let id = self.buffer_manager[index].id();
        let message = match result {
            Ok(message) => message,
            Err(error) => {
                if plan.using_lsp {
                    if let Some(original) = original {
                        if let Some(uri) = self.buffer_manager[index].uri()? {
                            self.restore_lsp_format_save_identity(id, &uri, original.rollback_file)
                                .await;
                        }
                    }
                }
                self.report_save_failure(index, error.to_string());
                self.finish_deferred_quit(id, false);
                return Ok(());
            }
        };
        self.committed_write(index);
        self.bleed_saved();
        let severity = if plan.warning.is_some() {
            Severity::Warning
        } else {
            Severity::Success
        };
        self.set_notification_message(severity, Some(plan.warning.unwrap_or(message)));
        if let Some(original) = original {
            if let Err(error) = self
                .sync_lsp_document_identity(original.uri_to_sync.as_deref(), index)
                .await
            {
                // The file is written, so a language server that failed is only worth a note.
                if plan.using_lsp && formatter_unavailable(&error) {
                    self.set_legacy_message(Some(format_fallback(
                        "sync_document_identity",
                        &error,
                    )));
                } else {
                    self.report_lsp_failure("rename document", &error);
                }
            }
        }
        self.notify_lsp_saved(index).await;
        self.notify_plugin_saved(index, runtime).await
    }
}

fn formatter_unavailable(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<crate::lsp::LspError>(),
        Some(
            crate::lsp::LspError::ProtocolError(_)
                | crate::lsp::LspError::RequestTimeout(_)
                | crate::lsp::LspError::ServerRestarted
        )
    )
}

fn format_fallback(stage: &str, error: impl std::fmt::Display) -> String {
    log!(
        "{}",
        json!({
            "event": "lsp_format_on_save_fallback",
            "level": "warn",
            "service": "red",
            "stage": stage,
            "error": error.to_string(),
        })
    );
    format!("format-on-save unavailable; saved unformatted: {error}")
}
