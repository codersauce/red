//! Editor-owned notification adapters and message-browser coordination.

use super::*;

const NOTICE_AGE_THRESHOLD: Duration = Duration::from_secs(10);
use crate::{
    notification::{MessageAction, Notification, NotificationCounts, NotificationState},
    ui::{MessageRow, MessagesPanel, MessagesView},
};

fn pack_for_message(config: &Config, record: &Notification) -> Option<(String, bool)> {
    use crate::notification::NotificationKey;
    if record.is_dismissed() || record.source != NotificationSource::Editor {
        return None;
    }
    let NotificationKey::Text(key) = record.key.as_ref()? else {
        return None;
    };
    pack_for_issue(config, key)
}

fn pack_for_issue(config: &Config, key: &str) -> Option<(String, bool)> {
    let (kind, name) = key.split_once(':')?;
    if kind == "lsp" && name.starts_with("rust:") {
        return Some(("rust".into(), true));
    }
    let mut matches = config.package_language_ids.iter().filter(|id| {
        let Some(spec) = config.languages.get(*id) else {
            return false;
        };
        match kind {
            "lsp" => spec.lsp.as_ref().is_some_and(|server| {
                name.strip_prefix(server.server.as_deref().unwrap_or(id.as_str()))
                    .is_some_and(|suffix| suffix.starts_with(':'))
            }),
            "formatter" => spec
                .formatter
                .as_ref()
                .is_some_and(|tool| tool.name == name),
            _ => false,
        }
    });
    let id = matches.next()?;
    // A shared formatter can have different plugins for each language.
    Some((
        if matches.next().is_none() {
            id.clone()
        } else {
            String::new()
        },
        kind == "lsp",
    ))
}

#[derive(Clone, Copy, Default)]
enum MessageFilter {
    #[default]
    All,
    Active,
    Attention,
    Problems,
}

impl MessageFilter {
    fn next(self) -> Self {
        match self {
            Self::All => Self::Active,
            Self::Active => Self::Attention,
            Self::Attention => Self::Problems,
            Self::Problems => Self::All,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Active => "active",
            Self::Attention => "needs attention",
            Self::Problems => "warnings/errors",
        }
    }
    fn includes(self, record: &Notification, now: Instant) -> bool {
        match self {
            Self::All => true,
            Self::Active => record.is_active(now),
            Self::Attention => record.needs_attention(now),
            Self::Problems => matches!(record.severity, Severity::Warning | Severity::Error),
        }
    }
}

pub(super) struct TransientMessage {
    pub(super) text: String,
    pub(super) severity: Severity,
    pub(super) until: Instant,
}

pub(super) struct MessageBrowser {
    return_dialog: Option<Box<dyn Component>>,
    confirming_install: Option<rust_analyzer_recovery::Offer>,
    selected: Option<NotificationId>,
    // Keep the viewed item in the attention filter until the user moves away.
    viewed_attention: Option<NotificationId>,
    query: String,
    searching: bool,
    filter: MessageFilter,
    scroll: usize,
    feedback: Option<String>,
    tasks: bool,
}

/// Last observed notification state. The default matches a new, empty center so
/// its first background poll does not invalidate otherwise reusable surfaces.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct NotificationPresentation {
    revision: u64,
    counts: NotificationCounts,
    frame: u64,
    status_until: Option<Instant>,
}

const NOTIFICATION_SEEN_AFTER: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct NotificationExposureKey {
    id: NotificationId,
    version: u64,
}

impl NotificationExposureKey {
    pub(super) fn for_record(record: &Notification) -> Option<Self> {
        record.is_unseen().then_some(Self {
            id: record.id,
            version: record.content_version,
        })
    }
}

pub(super) struct NotificationExposure {
    key: NotificationExposureKey,
    since: Instant,
}

fn record_state(record: &Notification, now: Instant) -> &'static str {
    match record.state {
        NotificationState::Running { .. } => "running",
        NotificationState::Finished(crate::notification::ProgressOutcome::Succeeded) => "succeeded",
        NotificationState::Finished(crate::notification::ProgressOutcome::Failed) => "failed",
        NotificationState::Finished(crate::notification::ProgressOutcome::Cancelled) => "cancelled",
        NotificationState::Notice if record.is_active(now) => "active",
        NotificationState::Notice => "history",
    }
}

fn record_details(record: &Notification, now: Instant) -> String {
    let timestamp: chrono::DateTime<chrono::Local> = record.updated_at.into();
    let body = record
        .content
        .details
        .as_deref()
        .unwrap_or(&record.content.summary);
    format!(
        "{} · {} · {}\n{} · {} occurrence{}\n\n{}{}",
        record.source.label(),
        record.severity.label(),
        record_state(record, now),
        timestamp.format("%Y-%m-%d %H:%M:%S"),
        record.occurrences,
        if record.occurrences == 1 { "" } else { "s" },
        crate::notification::detail_text(body),
        if record.content.truncated {
            "\n\n[Message truncated by Red]"
        } else {
            ""
        }
    )
}

pub(super) fn relative_notice_age(updated_at: SystemTime, now: SystemTime) -> Option<String> {
    let elapsed = now.duration_since(updated_at).ok()?;
    if elapsed < NOTICE_AGE_THRESHOLD {
        return None;
    }
    let seconds = elapsed.as_secs();
    let (value, unit) = if seconds < 60 {
        (seconds, "s")
    } else if seconds < 60 * 60 {
        (seconds / 60, "m")
    } else if seconds < 24 * 60 * 60 {
        (seconds / (60 * 60), "h")
    } else {
        (seconds / (24 * 60 * 60), "d")
    };
    Some(format!("{value}{unit} ago"))
}

fn mebibytes(bytes: usize) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

impl Editor {
    /// Operation-local feedback never enters the actionable inbox.
    pub(super) fn set_legacy_message(&mut self, message: Option<String>) {
        self.set_notification_message(Severity::Info, message);
    }

    /// The message a command left, and whether it reports a problem.
    pub(super) fn message_after_command(&self) -> Option<(bool, String)> {
        let text = self.last_error.clone().filter(|text| !text.is_empty())?;
        let problem = self
            .transient_message
            .as_ref()
            .is_some_and(|message| matches!(message.severity, Severity::Warning | Severity::Error));
        Some((problem, text))
    }

    pub(super) fn set_quiet_message(&mut self, message: Option<String>) {
        self.set_notification_message(Severity::Info, message);
    }

    pub(super) fn set_routine_error(&mut self, message: Option<String>) {
        self.set_notification_message(Severity::Error, message);
    }

    pub(super) fn set_foreground_message(&mut self, severity: Severity, message: Option<String>) {
        self.set_notification_message(severity, message);
    }

    pub(super) fn set_routine_foreground_message(&mut self, severity: Severity, message: String) {
        self.set_notification_message(severity, Some(message));
    }

    pub(super) fn set_routine_warning(&mut self, message: Option<String>) {
        self.set_notification_message(Severity::Warning, message);
    }

    pub(super) fn set_notification_message(&mut self, severity: Severity, message: Option<String>) {
        self.transient_message = message
            .as_ref()
            .filter(|text| !text.is_empty())
            .map(|text| TransientMessage {
                text: crate::notification::single_line(truncate_chars(text, 4_096)),
                severity,
                until: Instant::now() + Duration::from_secs(5),
            });
        self.last_error = message;
    }

    /// Publish only an unresolved condition with a concrete remedy. Producers own
    /// its stable key and must resolve it when that condition no longer applies.
    pub(super) fn report_issue(&mut self, key: String, message: String) {
        self.report_issue_details(key, &message, &message);
    }

    /// Keep the remedy visible in narrow terminals and the full failure in :messages.
    pub(super) fn report_lsp_startup_failure(&mut self, server_key: &str, details: &str) {
        if self.offer_server_hint(server_key, details) {
            return;
        }
        let key = format!("lsp:{server_key}");
        let Some((language, true)) = pack_for_issue(&self.config, &key) else {
            self.report_issue_details(key, details, details);
            return;
        };
        let command = crate::lsp::manager::launch_config(&self.config.lsp, server_key)
            .and_then(|s| std::path::Path::new(&s.command).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Language server");
        let remedy = format!(":LspStatus {language}");
        let summary = format!("{} · {command} unavailable", remedy.trim_end());
        self.report_issue_details(key, &summary, details);
    }

    pub(super) fn report_issue_details(&mut self, key: String, message: &str, details: &str) {
        let notice = Notice::new(NotificationSource::Editor, Severity::Error, message)
            .with_key(key)
            .with_details(details);
        if let Err(error) = self.publish_notification(notice) {
            log!("could not retain issue: {error}");
            self.notification_fallback = Some(message.to_owned());
        } else {
            self.notification_fallback = None;
        }
        self.set_notification_message(Severity::Error, Some(message.to_owned()));
    }

    /// Reports unsaved work of an earlier session once the background check has found some.
    pub(super) fn poll_unsaved_work(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError;
        let Some(result) = self.unsaved_work.as_ref().map(|found| found.try_recv()) else {
            return false;
        };
        if result != Err(TryRecvError::Empty) {
            self.unsaved_work = None;
        }
        if result.is_ok() {
            self.report_unsaved_work();
        }
        result.is_ok()
    }

    /// Says how to open what an earlier session didn't save.
    pub(crate) fn report_unsaved_work(&mut self) {
        let program = if self.native_window { "revide" } else { "red" };
        // Short enough for the bottom line of a terminal with 80 columns.
        let message = format!("`{program} --resume` brings back unsaved text.");
        let notice = Notice::new(
            NotificationSource::Editor,
            Severity::Warning,
            message.as_str(),
        )
        .with_key("session:unsaved");
        if let Err(error) = self.publish_notification(notice) {
            log!("could not retain the resume notice: {error}");
            self.notification_fallback = Some(message);
        }
    }

    pub(super) fn resolve_issue(&mut self, source: &NotificationSource, key: &str) {
        let key = crate::notification::NotificationKey::from(key);
        let ids: Vec<_> = self
            .notifications
            .records()
            .filter(|record| {
                &record.source == source
                    && record.key.as_ref() == Some(&key)
                    && !record.is_dismissed()
            })
            .map(|record| record.id)
            .collect();
        for id in ids {
            let _ = self.notifications.resolve(id);
        }
    }

    /// Resolves the editor's issues with this key, or with one that continues it after a colon.
    pub(super) fn resolve_issues_below(&mut self, prefix: &str) {
        let ids: Vec<_> = self
            .notifications
            .records()
            .filter(|record| {
                let Some(crate::notification::NotificationKey::Text(key)) = &record.key else {
                    return false;
                };
                record.source == NotificationSource::Editor
                    && key
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
            })
            .map(|record| record.id)
            .collect();
        for id in ids {
            let _ = self.notifications.resolve(id);
        }
    }

    pub(super) fn publish_plugin_issue(
        &mut self,
        owner: &str,
        key: &str,
        message: &str,
        remedy: &str,
    ) {
        self.publish_plugin_notice(
            owner,
            Severity::Error,
            &format!("issue:{key}"),
            message.to_string(),
            format!("{message}\n\n{remedy}"),
        );
    }

    pub(super) fn resolve_plugin_issue(&mut self, owner: &str, key: &str) {
        self.resolve_issue(
            &NotificationSource::Plugin {
                name: owner.to_string(),
                generation: 0,
            },
            &format!("issue:{key}"),
        );
    }

    pub(super) fn report_save_failure(&mut self, index: usize, message: String) {
        let id = self.buffer_manager[index].id();
        self.report_issue(
            format!("save:{}", id.as_u64()),
            format!("{} was not saved: {message}. Retry :w, use :saveas <file>, or discard the buffer deliberately.", self.buffer_manager[index].name()),
        );
        self.set_notification_message(Severity::Error, Some(message));
    }

    pub(super) fn set_navigation_boundary_warning(&mut self, target: &str) {
        self.set_routine_warning(Some(format!("No more {target} to move to")));
    }

    /// Reports that the plugin registry stopped `plugin` for the rest of the session.
    pub(super) fn publish_plugin_quarantine(
        &mut self,
        plugin: &str,
        stage: &str,
        path: &str,
        diagnostic: &str,
    ) {
        let summary = format!(
            "stopped for this session: {}",
            crate::plugin::quarantine_reason(diagnostic)
        );
        let details = format!(
            "Plugin: {plugin}\nStage: {stage}\nSource: {path}\n\n{diagnostic}\n\n\
             Red stopped this plugin for the rest of the session, so its commands and dialogs \
             are unavailable. Restart Red to load it again. If you are developing this \
             plugin, saving a fix reloads it. Run :plugin-status to see every plugin's state."
        );
        self.publish_plugin_notice(plugin, Severity::Error, "quarantine", summary, details);
    }

    /// Reports a request result the host skipped because it did not fit in the
    /// plugin's free heap.
    pub(super) fn publish_plugin_result_dropped(
        &mut self,
        plugin: &str,
        request: &str,
        needed: usize,
        available: usize,
    ) {
        let summary = format!(
            "dropped a {request} result too large for its memory ({} needed, {} free)",
            mebibytes(needed),
            mebibytes(available)
        );
        let details = format!(
            "Plugin: {plugin}\nRequest: {request}\nNeeded: {needed} bytes\nFree: {available} \
             bytes\n\nRed skipped this result instead of stopping the plugin. The plugin keeps \
             running, but whatever was waiting for this result will not receive it."
        );
        log!("{summary}: {details}");
        self.set_routine_warning(Some(format!("{plugin}: {summary}")));
    }

    fn publish_plugin_notice(
        &mut self,
        plugin: &str,
        severity: Severity,
        key: &str,
        summary: String,
        details: String,
    ) {
        let notice = Notice::new(
            NotificationSource::Plugin {
                name: plugin.to_string(),
                generation: 0,
            },
            severity,
            &summary,
        )
        .with_key(key)
        .with_details(details);
        let labeled = format!("{plugin}: {summary}");
        if let Err(error) = self.publish_notification(notice) {
            log!("could not retain plugin notice: {error}");
            self.set_notification_message(severity, Some(labeled));
        } else {
            self.last_error = Some(labeled);
        }
    }

    pub(super) fn notification_presentation_changed(&mut self) -> bool {
        self.notification_presentation_changed_at(Instant::now())
    }

    /// Called only after a native frame flush or a detached-client delivery succeeds.
    pub(super) fn notification_frame_presented(&mut self, now: Instant) {
        self.advance_notification_exposure(now);
        let candidate = self.notification_frame_candidate.filter(|key| {
            (self.terminal_output_enabled || self.notification_client_attached)
                && self.is_focused
                && !self.has_term()
                && self
                    .notifications
                    .get(key.id)
                    .and_then(NotificationExposureKey::for_record)
                    == Some(*key)
        });
        if self
            .notification_exposure
            .as_ref()
            .map(|exposure| exposure.key)
            != candidate
        {
            self.notification_exposure =
                candidate.map(|key| NotificationExposure { key, since: now });
        }
    }

    fn advance_notification_exposure(&mut self, now: Instant) {
        if (!self.terminal_output_enabled && !self.notification_client_attached)
            || !self.is_focused
            || self.has_term()
        {
            self.notification_exposure = None;
            return;
        }
        let Some(exposure) = &self.notification_exposure else {
            return;
        };
        let Some(record) = self
            .notifications
            .get(exposure.key.id)
            .filter(|record| NotificationExposureKey::for_record(record) == Some(exposure.key))
        else {
            self.notification_exposure = None;
            return;
        };
        let until = record
            .visible_until()
            .map_or(now, |deadline| now.min(deadline));
        if until.saturating_duration_since(exposure.since) >= NOTIFICATION_SEEN_AFTER {
            let id = exposure.key.id;
            self.notification_exposure = None;
            let _ = self.notifications.mark_read(id);
        }
    }

    fn notification_presentation_changed_at(&mut self, now: Instant) -> bool {
        self.advance_notification_exposure(now);
        let mut counts = self.notifications.inbox_counts(now);
        counts.active += usize::from(self.notification_fallback.is_some());
        let frame = if !self.has_term()
            && self
                .notifications
                .primary(now)
                .is_some_and(Notification::is_running)
        {
            now.saturating_duration_since(self.notification_animation_start)
                .as_millis() as u64
                / crate::ui::SPINNER_FRAME_INTERVAL_MS
        } else {
            0
        };
        let presentation = NotificationPresentation {
            revision: self.notifications.revision(),
            counts,
            frame,
            status_until: self
                .transient_message
                .as_ref()
                .filter(|status| now < status.until)
                .map(|status| status.until),
        };
        if self.notification_presentation == presentation {
            return false;
        }
        self.notification_presentation = presentation;
        if self
            .current_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.is_message_history())
        {
            self.refresh_message_browser();
        }
        true
    }

    /// A successful write or deliberate discard handles the buffer's outstanding work.
    pub(super) fn resolve_buffer_issues(&mut self, id: super::BufferId) {
        self.resolve_issue(
            &NotificationSource::Editor,
            &format!("save:{}", id.as_u64()),
        );
        let mut resolved = Vec::new();
        for (key, buffers) in &mut self.recovery_issue_buffers {
            buffers.remove(&id);
            if buffers.is_empty() {
                resolved.push(key.clone());
            }
        }
        for key in resolved {
            self.recovery_issue_buffers.remove(&key);
            self.resolve_issue(&NotificationSource::Editor, &key);
        }
    }

    pub(super) fn sync_persistent_notifications(&mut self) {
        let resolved: Vec<_> = self
            .notifications
            .records()
            .filter_map(|record| {
                if record.source != NotificationSource::Editor {
                    return None;
                }
                let crate::notification::NotificationKey::Text(key) = record.key.as_ref()? else {
                    return None;
                };
                let raw = key.strip_prefix("save:")?.parse::<u64>().ok()?;
                (!self
                    .buffer_manager
                    .iter()
                    .any(|buffer| buffer.id().as_u64() == raw))
                .then_some(record.id)
            })
            .collect();
        for id in resolved {
            if self
                .notifications
                .get(id)
                .is_some_and(|record| !record.is_dismissed())
            {
                let _ = self.notifications.resolve(id);
            }
        }

        let plugin_states = self.plugin_registry.status_rows();
        let resolved: Vec<_> = self
            .notifications
            .records()
            .filter_map(|record| {
                let NotificationSource::Plugin { name, .. } = &record.source else {
                    return None;
                };
                let row = plugin_states.iter().find(|row| &row.name == name);
                let quarantine = record.key.as_ref()
                    == Some(&crate::notification::NotificationKey::from("quarantine"));
                let cleared = row.is_some_and(|row| {
                    matches!(row.state, crate::plugin::PluginSessionState::Disabled)
                }) || (quarantine
                    && row.is_some_and(|row| {
                        matches!(row.state, crate::plugin::PluginSessionState::Active)
                    }));
                (cleared && !record.is_dismissed()).then_some(record.id)
            })
            .collect();
        for id in resolved {
            let _ = self.notifications.resolve(id);
        }
        let config = self.config_diagnostics_banner();
        self.sync_persistent_notification("configuration", config, true);
        let recovery = self.session_manager.warning().map(str::to_string);
        self.sync_persistent_notification("session-snapshot", recovery, false);
    }

    fn sync_persistent_notification(&mut self, key: &str, message: Option<String>, config: bool) {
        let index = usize::from(!config);
        if self.persistent_notification_messages[index] == message {
            return;
        }
        let current = if config {
            self.config_notification
        } else {
            self.session_notification
        };
        let previous_message = message.clone();
        let next = match message {
            Some(message) => {
                if let Some(id) = current {
                    let _ = self.notifications.resolve(id);
                }
                self.publish_notification(
                    Notice::new(NotificationSource::Editor, Severity::Warning, message)
                        .with_key(key),
                )
                .ok()
            }
            None => {
                if let Some(id) = current {
                    let _ = self.notifications.resolve(id);
                }
                None
            }
        };
        if next.is_some() || previous_message.is_none() {
            self.persistent_notification_messages[index] = previous_message;
        }
        if config {
            self.config_notification = next;
        } else {
            self.session_notification = next;
        }
    }

    fn message_ids(&self, now: Instant) -> Vec<NotificationId> {
        let Some(browser) = &self.message_browser else {
            return Vec::new();
        };
        let query = browser.query.to_lowercase();
        let mut records = self
            .notifications
            .records()
            .filter(|record| {
                (browser.tasks == !matches!(record.state, NotificationState::Notice))
                    && (browser.tasks || !record.is_dismissed())
                    && (browser.filter.includes(record, now)
                        || (matches!(browser.filter, MessageFilter::Attention)
                            && browser.viewed_attention == Some(record.id)
                            && browser.selected == Some(record.id)
                            && !record.is_dismissed()))
                    && (query.is_empty()
                        || record.source.label().to_lowercase().contains(&query)
                        || record.severity.label().contains(&query)
                        || record.content.summary.to_lowercase().contains(&query)
                        || record
                            .content
                            .details
                            .as_ref()
                            .is_some_and(|details| details.to_lowercase().contains(&query)))
            })
            .collect::<Vec<_>>();
        records.sort_by_key(|record| std::cmp::Reverse((record.is_active(now), record.id)));
        records.into_iter().map(|record| record.id).collect()
    }

    pub(super) fn open_messages(&mut self) {
        self.open_notification_browser(/*tasks*/ false);
    }

    fn open_notification_browser(&mut self, tasks: bool) {
        if self.message_browser.is_none() {
            self.message_browser = Some(MessageBrowser {
                return_dialog: self.current_dialog.take(),
                confirming_install: None,
                selected: None,
                viewed_attention: None,
                query: String::new(),
                searching: false,
                filter: MessageFilter::All,
                scroll: 0,
                feedback: None,
                tasks,
            });
        }
        if let Some(browser) = &mut self.message_browser {
            if browser.tasks != tasks {
                browser.tasks = tasks;
                browser.selected = None;
                browser.viewed_attention = None;
                browser.filter = MessageFilter::All;
                browser.query.clear();
                browser.searching = false;
                browser.scroll = 0;
                browser.feedback = None;
            }
        }
        self.refresh_message_browser();
    }

    pub(super) fn open_message_notification(&mut self, id: NotificationId) {
        self.open_tasks();
        if let Some(browser) = &mut self.message_browser {
            browser.selected = Some(id);
        }
        self.refresh_message_browser();
    }

    pub(super) fn open_tasks(&mut self) {
        self.open_notification_browser(/*tasks*/ true);
    }

    pub(super) fn close_messages(&mut self) {
        if let Some(browser) = self.message_browser.take() {
            self.current_dialog = browser.return_dialog;
        }
    }

    pub(super) fn selected_message_notification(&self) -> Option<NotificationId> {
        self.message_browser
            .as_ref()
            .and_then(|browser| browser.selected)
    }

    pub(super) fn refresh_message_browser(&mut self) {
        let now = Instant::now();
        let ids = self.message_ids(now);
        let Some(browser) = &mut self.message_browser else {
            return;
        };
        let selected = browser
            .selected
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
            .unwrap_or(0);
        browser.selected = ids.get(selected).copied();
        if let Some(id) = browser.selected {
            if matches!(browser.filter, MessageFilter::Attention)
                && self
                    .notifications
                    .get(id)
                    .is_some_and(Notification::is_unseen)
            {
                browser.viewed_attention = Some(id);
            }
            let _ = self.notifications.mark_read(id);
        }
        let rows = ids
            .iter()
            .filter_map(|id| self.notifications.get(*id))
            .map(|record| {
                let timestamp: chrono::DateTime<chrono::Local> = record.updated_at.into();
                MessageRow {
                    id: record.id,
                    severity: record.severity,
                    summary: record.content.summary.clone(),
                    metadata: format!(
                        "{} · {} · {}{}",
                        record.source.label(),
                        timestamp.format("%H:%M:%S"),
                        record_state(record, now),
                        if record.occurrences > 1 {
                            format!(" · ×{}", record.occurrences)
                        } else {
                            String::new()
                        }
                    ),
                }
            })
            .collect();
        let mut detail = browser
            .selected
            .and_then(|id| self.notifications.get(id))
            .map(|record| record_details(record, now))
            .unwrap_or_else(|| {
                if browser.tasks { "Shell and update output appears here. Use :jobs to reopen it." } else { "No unresolved issues. Routine feedback stays in the status line; :jobs opens command output." }.to_string()
            });
        let mut counts = if browser.tasks {
            self.notifications.task_counts(now)
        } else {
            self.notifications.inbox_counts(now)
        };
        if let Some(fallback) = &self.notification_fallback {
            counts.active += 1;
            detail = format!("Latest message could not be retained:\n{fallback}\n\n{detail}");
        }
        let offer = browser
            .selected
            .and_then(|id| self.notifications.get(id))
            .and_then(|record| self.rust_analyzer_recovery.offer(record));
        let can_install = offer.is_some() && !self.rust_analyzer_recovery.busy();
        if !can_install || browser.confirming_install.as_ref() != offer {
            browser.confirming_install = None;
        }
        if let Some(offer) = offer {
            if browser.confirming_install.is_some() {
                detail = format!(
                    "Install rust-analyzer and retry?\n\n{}\n\nY to confirm, Esc to cancel",
                    offer.command()
                );
            } else {
                detail.push_str(&format!("\n\n{}\n\ny copies the command. After a manual install, run :languages reload.", offer.command()));
            }
        }
        let has_pack_tools = offer.is_none()
            && browser
                .selected
                .and_then(|id| self.notifications.get(id))
                .and_then(|record| pack_for_message(&self.config, record))
                .is_some();
        let view = MessagesView {
            can_install,
            has_pack_tools,
            confirming_install: browser.confirming_install.is_some(),
            tasks: browser.tasks,
            rows,
            selected,
            detail,
            scroll: browser.scroll,
            query: browser.query.clone(),
            searching: browser.searching,
            filter: browser.filter.label(),
            counts,
            can_cancel: browser
                .selected
                .is_some_and(|id| self.shell_commands.has_notification(id)),
            feedback: browser.feedback.clone().or_else(|| {
                self.notification_fallback
                    .as_ref()
                    .map(|_| "History full; latest message was not retained".to_string())
            }),
        };
        self.current_dialog = Some(Box::new(MessagesPanel::new(
            view,
            usize::from(self.size.0),
            usize::from(self.size.1.saturating_sub(2)),
            &self.theme,
        )));
    }

    pub(super) fn handle_message_action(&mut self, action: &MessageAction) {
        if matches!(action, MessageAction::Close) {
            self.close_messages();
            return;
        }
        let now = Instant::now();
        let ids = self.message_ids(now);
        let Some(browser) = &mut self.message_browser else {
            return;
        };
        browser.feedback = None;
        let offer = browser
            .selected
            .and_then(|id| self.notifications.get(id))
            .and_then(|record| self.rust_analyzer_recovery.offer(record));
        let confirmation = browser.confirming_install.take();
        let selected = browser
            .selected
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
            .unwrap_or(0);
        match action {
            MessageAction::Select(id) if ids.contains(id) => {
                browser.selected = Some(*id);
                browser.scroll = 0;
            }
            MessageAction::Select(_) => {}
            MessageAction::Next | MessageAction::Previous => {
                let next = if matches!(action, MessageAction::Next) {
                    selected.saturating_add(1).min(ids.len().saturating_sub(1))
                } else {
                    selected.saturating_sub(1)
                };
                let next = ids.get(next).copied();
                if browser.selected != next {
                    browser.selected = next;
                    browser.scroll = 0;
                }
            }
            MessageAction::Search => browser.searching = true,
            MessageAction::Query(text) => {
                let text = text.replace(['\r', '\n'], " ");
                if browser.query.len().saturating_add(text.len()) <= 4_096 {
                    browser.query.push_str(&text);
                }
                browser.scroll = 0;
            }
            MessageAction::Backspace => {
                browser.query.pop();
                browser.scroll = 0;
            }
            MessageAction::DeletePreviousWord => {
                crate::unicode_utils::delete_last_word(&mut browser.query);
                browser.scroll = 0;
            }
            MessageAction::EndSearch => browser.searching = false,
            MessageAction::ClearSearch => {
                browser.query.clear();
                browser.searching = false;
                browser.scroll = 0;
            }
            MessageAction::CycleFilter => {
                browser.filter = browser.filter.next();
                browser.viewed_attention = None;
                browser.selected = None;
                browser.scroll = 0;
            }
            MessageAction::Install => {
                if offer.is_none() {
                    if let Some((group, lsp)) = browser
                        .selected
                        .and_then(|id| self.notifications.get(id))
                        .and_then(|record| pack_for_message(&self.config, record))
                    {
                        let setup = browser
                            .selected
                            .is_some_and(|id| self.server_setup.contains(id));
                        self.close_messages();
                        if setup {
                            self.setup_language_server(&group);
                        } else {
                            self.inspect_pack_tools(&group, lsp);
                        }
                        return;
                    }
                }
                browser.confirming_install = offer.cloned();
                browser.scroll = 0;
            }
            MessageAction::CancelInstall => {}
            MessageAction::ConfirmInstall => {
                if let Some(confirmed) = confirmation.filter(|confirmed| Some(confirmed) == offer) {
                    self.install_rust_analyzer(confirmed);
                    return;
                }
            }
            MessageAction::Acknowledge => {
                self.notification_fallback = None;
                browser.viewed_attention = None;
                if let Some(id) = browser.selected {
                    let running = self
                        .notifications
                        .get(id)
                        .is_some_and(Notification::is_running);
                    let _ = self.notifications.acknowledge(id);
                    if matches!(browser.filter, MessageFilter::Attention) {
                        browser.selected = None;
                    }
                    browser.feedback = Some(
                        if running {
                            "Marked read; operation is still running"
                        } else {
                            "Acknowledged"
                        }
                        .to_string(),
                    );
                }
            }
            MessageAction::ClearInactive => {
                let removed = if browser.tasks {
                    self.notifications.clear_inactive(now)
                } else {
                    0
                };
                browser.feedback = Some(format!("Cleared {removed} completed jobs"));
            }
            MessageAction::Copy => {
                if let Some(offer) = offer {
                    let command = offer.command();
                    browser.feedback = Some("Copied install command".into());
                    self.set_default_register(Content::charwise(command));
                } else if let Some(record) =
                    browser.selected.and_then(|id| self.notifications.get(id))
                {
                    let text = record
                        .content
                        .details
                        .as_ref()
                        .unwrap_or(&record.content.summary)
                        .clone();
                    browser.feedback = Some("Copied message".to_string());
                    self.set_default_register(Content::charwise(text));
                }
            }
            MessageAction::ScrollDown => browser.scroll = browser.scroll.saturating_add(5),
            MessageAction::ScrollUp => browser.scroll = browser.scroll.saturating_sub(5),
            MessageAction::ScrollTo(scroll) => browser.scroll = *scroll,
            MessageAction::Close => unreachable!(),
        }
        self.refresh_message_browser();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_notice_age_uses_compact_units_after_the_threshold() {
        let now = SystemTime::now();
        assert_eq!(relative_notice_age(now - Duration::from_secs(9), now), None);
        assert_eq!(
            relative_notice_age(now - Duration::from_secs(12), now).as_deref(),
            Some("12s ago")
        );
        assert_eq!(
            relative_notice_age(now - Duration::from_secs(12 * 60), now).as_deref(),
            Some("12m ago")
        );
        assert_eq!(
            relative_notice_age(now - Duration::from_secs(2 * 60 * 60), now).as_deref(),
            Some("2h ago")
        );
        assert_eq!(
            relative_notice_age(now - Duration::from_secs(3 * 24 * 60 * 60), now).as_deref(),
            Some("3d ago")
        );
    }

    #[test]
    fn unsaved_work_is_reported_once_with_the_command_of_this_program() {
        for (native_window, command) in [(false, "`red --resume`"), (true, "`revide --resume`")] {
            let mut editor = editor(80, 24);
            editor.native_window = native_window;
            let (found, unsaved_work) = std::sync::mpsc::channel();
            editor.unsaved_work = Some(unsaved_work);
            assert!(!editor.poll_unsaved_work(), "the check still runs");

            found.send(()).unwrap();
            assert!(editor.poll_unsaved_work());
            assert!(!editor.poll_unsaved_work());
            let reported: Vec<_> = editor
                .notifications
                .records()
                .filter(|record| record.content.summary.contains(command))
                .collect();
            assert_eq!(reported.len(), 1);
        }

        let mut editor = editor(80, 24);
        editor.unsaved_work = Some(std::sync::mpsc::channel().1);
        assert!(!editor.poll_unsaved_work(), "the check has found nothing");
        assert!(editor.unsaved_work.is_none());
    }

    #[test]
    fn language_tool_actions_resolve_the_failed_pack_server() {
        let mut editor = editor(100, 24);
        let runtime = Runtime::new();
        for name in ["LspStatus", "LspInstall", "LspUpdate"] {
            assert_eq!(
                editor.handle_command(&format!("{name} k1"), &runtime),
                vec![Action::PluginManagerSelect("servers:k1".into())]
            );
        }
        assert_eq!(
            editor.handle_command("LspSetup k1", &runtime),
            vec![Action::PluginManagerSelect("setup:k1".into())]
        );
        assert_eq!(
            editor.handle_command("LspSetup", &runtime),
            vec![Action::PluginManagerSelect("setup:".into())]
        );
        editor.config.languages.insert(
            "k1".into(),
            crate::config::LanguageConfig {
                lsp: Some(crate::config::LanguageLspConfig {
                    command: Some("k1lsp".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        editor.config.package_language_ids.insert("k1".into());
        let mut server = editor.config.lsp.servers["rust"].clone();
        server.command = "k1lsp".into();
        server.env.insert("PATH".into(), String::new());
        editor.config.lsp.servers.insert("k1".into(), server);
        let failure = "k1 failed to start k1lsp: No such file or directory. Workspace: /project";
        editor.report_lsp_startup_failure("k1:/project", failure);
        assert!(editor.notifications.primary(Instant::now()).is_none());
        assert!(editor
            .notifications
            .records()
            .any(|n| n.content.details.as_deref() == Some(failure)
                && n.content.summary.starts_with(":LspSetup k1")));
        editor.open_messages();
        let event = Event::Key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        let dialog = editor.current_dialog.as_mut().unwrap();
        assert!(matches!(
            dialog.handle_event(&event),
            Some(KeyAction::Single(Action::MessageHistory(
                MessageAction::Install
            )))
        ));
        editor.config.package_language_ids.clear();
        editor.refresh_message_browser();
        assert!(editor
            .current_dialog
            .as_mut()
            .unwrap()
            .handle_event(&event)
            .is_none());
    }

    #[test]
    fn word_backspace_updates_the_editor_owned_message_query() {
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let mut editor = editor(100, 24);
            editor.open_messages();
            editor.handle_message_action(&MessageAction::Search);
            editor.handle_message_action(&MessageAction::Query("one 👨‍👩‍👧e\u{301}".into()));
            let event = Event::Key(KeyEvent::new(KeyCode::Backspace, modifiers));
            let Some(KeyAction::Single(Action::MessageHistory(action))) =
                editor.current_dialog.as_mut().unwrap().handle_event(&event)
            else {
                panic!("message search did not handle word backspace");
            };
            editor.handle_message_action(&action);
            let browser = editor.message_browser.as_ref().unwrap();
            assert_eq!(browser.query, "one ");
            assert!(browser.searching);
            assert_eq!(browser.scroll, 0);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rust_analyzer_recovery_preserves_the_server_rustup_home() {
        let mut editor = editor(100, 32);
        let home = "/tmp/Red user's toolchains";
        let error = crate::lsp::LspError::MissingRustAnalyzer {
            toolchain: "stable-aarch64-apple-darwin".into(),
            rustup_home: Some(home.into()),
        };
        editor.handle_lsp_message(
            &InboundMessage::ClientFailure {
                source: LspRequestSource {
                    key: "rust:/project".into(),
                    instance: 1,
                },
                error,
            },
            None,
        );
        editor.open_messages();
        editor.handle_message_action(&MessageAction::Install);
        let offer = editor
            .message_browser
            .as_ref()
            .unwrap()
            .confirming_install
            .clone()
            .unwrap();
        assert_eq!(
            offer.command(),
            r"env RUSTUP_HOME='/tmp/Red user'\''s toolchains' rustup component add rust-analyzer --toolchain stable-aarch64-apple-darwin"
        );
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", r#"test "$RUSTUP_HOME" = "$EXPECTED_HOME""#]);
        command.env("EXPECTED_HOME", home);
        offer.install(command).await.unwrap();
    }

    #[test]
    fn rust_analyzer_recovery_binds_confirmation_to_the_displayed_issue() {
        let mut editor = editor(100, 32);
        editor.config.clipboard.enabled = false;
        editor.report_missing_rust_analyzer("rust:/project", "1.99.1-aarch64-apple-darwin", None);
        editor.open_messages();
        editor.handle_message_action(&MessageAction::Copy);
        assert_eq!(
            editor.registers[&DEFAULT_REGISTER].text,
            "rustup component add rust-analyzer --toolchain 1.99.1-aarch64-apple-darwin"
        );
        editor.handle_message_action(&MessageAction::Install);
        assert!(editor
            .message_browser
            .as_ref()
            .unwrap()
            .confirming_install
            .is_some());
        editor.handle_message_action(&MessageAction::CancelInstall);
        assert!(editor
            .message_browser
            .as_ref()
            .unwrap()
            .confirming_install
            .is_none());
        editor.handle_message_action(&MessageAction::Install);
        editor.report_issue("lsp:rust:/project".into(), "different failure".into());
        editor.handle_message_action(&MessageAction::ConfirmInstall);
        assert!(!editor.rust_analyzer_recovery.busy());
        assert!(editor
            .message_browser
            .as_ref()
            .unwrap()
            .confirming_install
            .is_none());
    }

    fn editor(width: usize, height: usize) -> Editor {
        let config = Config::default();
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            width,
            height,
            config,
            Theme::default(),
            vec![Buffer::new(None, "hello".to_string())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor
    }

    #[tokio::test]
    async fn failed_save_remains_one_issue_until_the_buffer_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut editor = editor(100, 24);
        // A directory cannot be replaced with this file's contents.
        editor.current_buffer_mut().file = Some(dir.path().to_string_lossy().into_owned());
        editor.current_buffer_mut().insert_str(0, 0, "unsaved ");
        editor
            .test_execute_production_action(Action::Save)
            .await
            .unwrap();
        editor
            .test_execute_production_action(Action::Save)
            .await
            .unwrap();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 1);
        let id = editor.notifications.records().next().unwrap().id;
        editor.notifications.mark_read(id).unwrap();
        editor.sync_persistent_notifications();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 1);
        let target = dir.path().join("saved.txt");
        editor
            .test_execute_production_action(Action::SaveAs(target.to_string_lossy().into_owned()))
            .await
            .unwrap();
        editor.sync_persistent_notifications();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 0);
        assert_eq!(std::fs::read_to_string(target).unwrap(), "unsaved hello");
    }

    #[tokio::test]
    async fn clean_buffer_failed_save_as_stays_until_success() {
        let dir = tempfile::tempdir().unwrap();
        let mut editor = editor(100, 24);
        editor.current_buffer_mut().mark_saved();
        editor
            .test_execute_production_action(Action::SaveAs(
                dir.path().to_string_lossy().into_owned(),
            ))
            .await
            .unwrap();
        assert!(!editor.current_buffer().is_dirty());
        editor.sync_persistent_notifications();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 1);
        editor
            .test_execute_production_action(Action::SaveAs(
                dir.path().join("saved.txt").to_string_lossy().into_owned(),
            ))
            .await
            .unwrap();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 0);
    }

    #[tokio::test]
    async fn recovered_buffers_resolve_only_after_every_buffer_is_handled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.txt");
        std::fs::write(&path, "original").unwrap();
        let mut source = editor(100, 24);
        source.current_buffer_mut().file = Some(path.to_string_lossy().into_owned());
        source.buffer_manager.push_buffer(Buffer::new(
            Some(path.to_string_lossy().into_owned()),
            "duplicate".into(),
        ));
        let snapshot = source.test_session_snapshot();
        std::fs::write(&path, "changed externally").unwrap();
        let mut recovered = editor(100, 24);
        recovered.buffer_manager = crate::editor::buffer_manager::BufferManager::with_buffers(
            Editor::buffers_from_session_snapshot(&snapshot),
        );
        recovered.restore_session_snapshot(&snapshot).unwrap();
        assert_eq!(
            recovered.notifications.inbox_counts(Instant::now()).total,
            2
        );
        recovered
            .test_execute_production_action(Action::SaveAs(
                dir.path().join("first.txt").to_string_lossy().into_owned(),
            ))
            .await
            .unwrap();
        assert_eq!(
            recovered.notifications.inbox_counts(Instant::now()).total,
            2
        );
        recovered.select_buffer(1);
        recovered
            .test_execute_production_action(Action::DeleteBuffer(true))
            .await
            .unwrap();
        assert_eq!(
            recovered.notifications.inbox_counts(Instant::now()).total,
            0
        );
    }

    #[test]
    fn routine_feedback_is_transient_even_when_it_is_an_error() {
        let mut editor = editor(100, 24);
        for _ in 0..100 {
            editor.set_quiet_message(Some("clipboard copy sent".into()));
            editor.set_routine_warning(Some("Pattern not found".into()));
            editor.set_notification_message(Severity::Error, Some("command failed".into()));
        }
        assert_eq!(editor.notifications.counts(Instant::now()).total, 0);
        let mut buffer = RenderBuffer::new(100, 24, &Style::default());
        editor.draw_commandline(&mut buffer);
        assert!(render_text_rows(&buffer)
            .last()
            .unwrap()
            .contains("command failed"));
        editor.transient_message.as_mut().unwrap().until = Instant::now();
        editor.draw_commandline(&mut buffer);
        assert!(!render_text_rows(&buffer)
            .last()
            .unwrap()
            .contains("command failed"));
        editor.open_messages();
        assert!(editor.message_ids(Instant::now()).is_empty());
    }

    #[test]
    fn issues_coalesce_and_resolve_without_losing_job_output() {
        let mut editor = editor(100, 24);
        editor.report_issue("save:test".into(), "Save failed; retry :w".into());
        editor.report_issue("save:test".into(), "Save still failed; retry :w".into());
        let id = editor.notifications.records().next().unwrap().id;
        assert_eq!(editor.notifications.get(id).unwrap().occurrences, 2);
        let job = editor
            .notifications
            .begin_progress(
                NotificationSource::Editor,
                "test-job",
                crate::notification::MessageContent::new("shell output"),
                crate::notification::ProgressPriority::UserInitiated,
                NotificationTime::now(),
            )
            .unwrap();
        editor.open_tasks();
        assert!(!editor.notifications.get(id).unwrap().read);
        editor.open_messages();
        assert_eq!(editor.message_ids(Instant::now()), vec![id]);
        editor.notifications.mark_read(id).unwrap();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 1);
        editor.open_tasks();
        assert_eq!(editor.message_ids(Instant::now()), vec![job]);
        editor.resolve_issue(&NotificationSource::Editor, "save:test");
        editor.open_messages();
        assert!(editor.message_ids(Instant::now()).is_empty());
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 0);
        editor.open_tasks();
        assert_eq!(editor.message_ids(Instant::now()), vec![job]);
    }

    #[test]
    fn rpc_issues_require_a_remedy_and_cannot_resolve_another_plugins_issue() {
        let mut editor = editor(100, 24);
        let publish = crate::plugin::rpc::ISSUE_PUBLISH_METHOD;
        let resolve = crate::plugin::rpc::ISSUE_RESOLVE_METHOD;
        assert!(editor
            .rpc_issue_request("one", publish, &json!({"key":"auth", "message":"Sign in"}))
            .is_err());
        editor.rpc_issue_request("one", publish, &json!({"key":"auth", "message":"Sign in", "remedy":"Open account settings and sign in"})).unwrap();
        editor
            .rpc_issue_request("two", resolve, &json!({"key":"auth"}))
            .unwrap();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 1);
        editor
            .rpc_issue_request("one", resolve, &json!({"key":"auth"}))
            .unwrap();
        assert_eq!(editor.notifications.inbox_counts(Instant::now()).total, 0);
    }

    fn publish_info(editor: &mut Editor, text: &str, now: NotificationTime) -> NotificationId {
        editor
            .notifications
            .publish(
                Notice::new(NotificationSource::Editor, Severity::Info, text),
                now,
            )
            .unwrap()
    }

    fn present(editor: &mut Editor, now: Instant) {
        let mut buffer = RenderBuffer::new(
            usize::from(editor.size.0),
            usize::from(editor.size.1),
            &Style::default(),
        );
        editor.draw_commandline(&mut buffer);
        editor.notification_frame_presented(now);
    }

    #[test]
    fn only_delivered_information_becomes_seen_after_one_second() {
        let mut editor = editor(100, 24);
        let now = NotificationTime::now();
        let id = publish_info(&mut editor, "meaningful result", now);
        present(&mut editor, now.monotonic);
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(2));
        assert!(editor.notifications.get(id).unwrap().is_unseen());

        editor.notification_client_attached = true;
        present(&mut editor, now.monotonic);
        assert!(editor.notification_presentation_changed_at(now.monotonic));
        assert!(!editor
            .notification_presentation_changed_at(now.monotonic + Duration::from_millis(999)));
        assert!(editor.notifications.get(id).unwrap().is_unseen());
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(1));
        assert!(!editor.notifications.get(id).unwrap().is_unseen());
        assert!(editor
            .notifications
            .get(id)
            .unwrap()
            .is_active(now.monotonic));
        assert!(editor.notification_presentation_changed_at(now.monotonic + Duration::from_secs(1)));
        assert!(
            !editor.notification_presentation_changed_at(now.monotonic + Duration::from_secs(1))
        );
    }

    #[test]
    fn a_message_too_narrow_to_read_remains_missed() {
        let mut editor = editor(7, 4);
        editor.notification_client_attached = true;
        let now = NotificationTime::now();
        let id = publish_info(&mut editor, "meaningful result", now);
        present(&mut editor, now.monotonic);
        assert!(editor.notification_frame_candidate.is_none());
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(2));
        assert!(editor.notifications.get(id).unwrap().is_unseen());

        editor.size = (100, 24);
        present(&mut editor, now.monotonic + Duration::from_secs(2));
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(3));
        assert!(!editor.notifications.get(id).unwrap().is_unseen());
    }

    #[test]
    fn replaced_or_obscured_information_remains_missed() {
        let mut editor = editor(100, 24);
        editor.notification_client_attached = true;
        let now = NotificationTime::now();
        let first = publish_info(&mut editor, "first result", now);
        present(&mut editor, now.monotonic);
        let second = publish_info(&mut editor, "second result", now);
        present(&mut editor, now.monotonic + Duration::from_millis(400));
        editor.advance_notification_exposure(now.monotonic + Duration::from_millis(1400));
        assert!(editor.notifications.get(first).unwrap().is_unseen());
        assert!(!editor.notifications.get(second).unwrap().is_unseen());

        let third = publish_info(&mut editor, "third result", now);
        present(&mut editor, now.monotonic);
        editor.mode = Mode::Command;
        present(&mut editor, now.monotonic + Duration::from_millis(400));
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(2));
        assert!(editor.notifications.get(third).unwrap().is_unseen());
        editor.mode = Mode::Normal;
        present(&mut editor, now.monotonic + Duration::from_secs(2));
        editor.is_focused = false;
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(3));
        assert!(editor.notifications.get(third).unwrap().is_unseen());
    }

    #[test]
    fn keyed_replacement_starts_a_fresh_exposure_interval() {
        let mut editor = editor(100, 24);
        editor.notification_client_attached = true;
        let now = NotificationTime::now();
        let notice =
            || Notice::new(NotificationSource::Editor, Severity::Info, "result").with_key("job");
        let id = editor.notifications.publish(notice(), now).unwrap();
        present(&mut editor, now.monotonic);
        assert_eq!(editor.notifications.publish(notice(), now).unwrap(), id);
        present(&mut editor, now.monotonic + Duration::from_millis(700));
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(1));
        assert!(editor.notifications.get(id).unwrap().is_unseen());
        editor.advance_notification_exposure(now.monotonic + Duration::from_millis(1700));
        assert!(!editor.notifications.get(id).unwrap().is_unseen());
    }

    #[test]
    fn expiry_caps_exposure_and_warnings_are_never_auto_acknowledged() {
        let mut editor = editor(100, 24);
        editor.notification_client_attached = true;
        let now = NotificationTime::now();
        let info = publish_info(&mut editor, "late result", now);
        present(&mut editor, now.monotonic + Duration::from_millis(3500));
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(10));
        assert!(editor.notifications.get(info).unwrap().is_unseen());

        let warning = editor
            .notifications
            .publish(
                Notice::new(NotificationSource::Editor, Severity::Warning, "check this"),
                now,
            )
            .unwrap();
        present(&mut editor, now.monotonic);
        editor.advance_notification_exposure(now.monotonic + Duration::from_secs(10));
        assert!(editor
            .notifications
            .get(warning)
            .unwrap()
            .needs_acknowledgment(now.monotonic));
    }

    #[tokio::test]
    async fn detached_delivery_and_disconnect_bound_exposure() {
        let mut core = DetachedEditorCore::new(editor(100, 24)).await.unwrap();
        let first = publish_info(&mut core.editor, "detached result", NotificationTime::now());
        core.editor.render(&mut core.render_buffer).unwrap();
        core.finish_render().unwrap();
        assert!(core.editor.notification_exposure.is_none());
        core.mark_frame_presented(core.revision.saturating_add(1));
        assert!(core.editor.notification_exposure.is_none());
        core.mark_frame_presented(core.revision);
        let since = core.editor.notification_exposure.as_ref().unwrap().since;
        core.editor
            .advance_notification_exposure(since + Duration::from_secs(1));
        assert!(!core.editor.notifications.get(first).unwrap().is_unseen());

        core.client_disconnected();
        let second = publish_info(&mut core.editor, "another result", NotificationTime::now());
        core.editor.render(&mut core.render_buffer).unwrap();
        core.editor
            .advance_notification_exposure(Instant::now() + Duration::from_secs(2));
        assert!(core.editor.notifications.get(second).unwrap().is_unseen());
    }

    #[test]
    fn quiet_feedback_leaves_no_badge_and_attention_filter_keeps_the_viewed_item() {
        let mut editor = editor(100, 24);
        editor.set_notification_message(Severity::Success, Some("file saved".into()));
        editor.set_quiet_message(Some("copied".into()));
        let mut buffer = RenderBuffer::new(100, 24, &Style::default());
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(row.contains("copied"));
        assert!(!row.contains(":messages"));
        assert_eq!(editor.notifications.counts(Instant::now()).unread, 0);

        let first = publish_info(&mut editor, "first result", NotificationTime::now());
        let second = publish_info(&mut editor, "second result", NotificationTime::now());
        editor.open_messages(); // Viewing the newest item marks only that item read.
        assert!(!editor.notifications.get(second).unwrap().is_unseen());
        editor.handle_message_action(&MessageAction::CycleFilter);
        editor.handle_message_action(&MessageAction::CycleFilter);
        assert_eq!(editor.message_ids(Instant::now()), vec![first]);
        assert!(!editor.notifications.get(first).unwrap().is_unseen());
        editor.refresh_message_browser();
        assert_eq!(editor.message_ids(Instant::now()), vec![first]);
        editor.handle_message_action(&MessageAction::Acknowledge);
        assert!(editor.message_ids(Instant::now()).is_empty());
    }

    #[tokio::test]
    async fn print_warning_is_transient_and_does_not_require_acknowledgment() {
        let mut editor = editor(100, 24);
        let mut buffer = RenderBuffer::new(100, 24, &Style::default());
        let mut runtime = Runtime::new();

        editor
            .execute(
                &Action::PrintWarning("No more Git hunks to move to".to_string()),
                &mut buffer,
                &mut runtime,
            )
            .await
            .unwrap();

        let warning = editor.transient_message.as_ref().unwrap();
        assert_eq!(warning.severity, Severity::Warning);
        assert_eq!(editor.notifications.records().count(), 0);
        assert_eq!(
            editor
                .notifications
                .counts(Instant::now())
                .needs_acknowledgment,
            0
        );
        assert_eq!(
            editor.last_error.as_deref(),
            Some("No more Git hunks to move to")
        );
    }

    #[test]
    fn foreground_command_result_leads_while_retained_error_stays_visible_in_badge() {
        let mut editor = editor(120, 24);
        editor
            .publish_notification(Notice::new(
                NotificationSource::Editor,
                Severity::Error,
                "old diagnostics failure",
            ))
            .unwrap();
        editor.set_foreground_message(Severity::Success, Some(":wa — no modified buffers".into()));

        let mut buffer = RenderBuffer::new(120, 24, &Style::default());
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();

        assert!(row.contains(":wa — no modified buffers"), "{row}");
        assert!(row.contains("1 needs attention"), "{row}");
        assert!(!row.contains("old diagnostics failure"), "{row}");
    }

    #[test]
    fn routine_foreground_warning_leads_without_needing_attention() {
        let mut editor = editor(120, 24);
        editor
            .publish_notification(Notice::new(
                NotificationSource::Editor,
                Severity::Error,
                "plugin stopped",
            ))
            .unwrap();
        editor.set_routine_foreground_message(
            Severity::Warning,
            "`Crash` is unavailable because plugin `crashy` was stopped".into(),
        );

        let mut buffer = RenderBuffer::new(120, 24, &Style::default());
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();

        assert!(row.contains("`Crash` is unavailable"), "{row}");
        assert!(row.contains("1 needs attention"), "{row}");
        assert!(!row.contains("plugin stopped"), "{row}");
    }

    #[test]
    fn resurfaced_lsp_error_shows_its_source_and_age() {
        let mut editor = editor(120, 24);
        let now = NotificationTime::now();
        editor
            .notifications
            .publish(
                Notice::new(
                    NotificationSource::LanguageServer {
                        name: "rust".into(),
                        workspace_root: "/tmp/project".into(),
                        generation: 0,
                    },
                    Severity::Error,
                    "diagnostics failed for pull_requests_screen.rs",
                ),
                NotificationTime {
                    monotonic: now.monotonic,
                    wall: now.wall - Duration::from_secs(12 * 60),
                },
            )
            .unwrap();

        let mut buffer = RenderBuffer::new(120, 24, &Style::default());
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();

        assert!(
            row.contains("rust: diagnostics failed for pull_requests_screen.rs"),
            "{row}"
        );
        assert!(row.contains("(12m ago)"), "{row}");
    }

    #[test]
    fn presentation_ignores_an_empty_center_but_detects_arrivals_and_expiry() {
        let mut editor = editor(90, 12);
        assert!(!editor.notification_presentation_changed());
        assert!(!editor.notification_presentation_changed());

        let id = editor
            .publish_notification(Notice::new(
                NotificationSource::Editor,
                Severity::Error,
                "save failed",
            ))
            .unwrap();
        assert!(editor.notification_presentation_changed());
        assert!(!editor.notification_presentation_changed());
        editor.notifications.acknowledge(id).unwrap();
        assert!(editor.notification_presentation_changed());
        assert!(!editor.notification_presentation_changed());

        let now = NotificationTime::now();
        editor
            .notifications
            .publish(
                Notice::new(NotificationSource::Editor, Severity::Info, "saved"),
                now,
            )
            .unwrap();
        assert!(editor.notification_presentation_changed_at(now.monotonic));
        let after_expiry = now.monotonic + Duration::from_secs(4);
        assert!(editor.notification_presentation_changed_at(after_expiry));
        assert!(!editor.notification_presentation_changed_at(after_expiry));
    }

    #[tokio::test]
    async fn routine_messages_clear_after_unrelated_actions() {
        let mut editor = editor(90, 12);
        let mut buffer = RenderBuffer::new(90, 12, &Style::default());
        let mut runtime = Runtime::new();
        for message in ["first message", "second message"] {
            editor
                .execute(
                    &Action::Print(message.to_string()),
                    &mut buffer,
                    &mut runtime,
                )
                .await
                .unwrap();
        }
        editor
            .execute(&Action::Refresh, &mut buffer, &mut runtime)
            .await
            .unwrap();
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(!row.contains("second message"), "{row}");
        assert!(!row.contains("missed"), "{row}");
        assert!(editor.last_error.is_none());

        editor.mode = Mode::Command;
        editor.command =
            vimlet::CommandLine::new(vimlet::PromptKind::Ex, "write pending.txt").unwrap();
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(row.starts_with(":write pending.txt"));
        assert!(!row.contains("missed"));
    }

    #[test]
    fn bottom_line_prioritizes_errors_and_reports_concurrent_progress() {
        use crate::notification::{MessageContent, ProgressPriority};
        let mut editor = editor(100, 12);
        let now = NotificationTime::now();
        editor
            .notifications
            .begin_progress(
                NotificationSource::Editor,
                "index",
                MessageContent::new("indexing"),
                ProgressPriority::Background,
                now,
            )
            .unwrap();
        let mut buffer = RenderBuffer::new(100, 12, &Style::default());
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(
            row.contains("indexing") && !row.contains(":messages"),
            "{row}"
        );
        editor.mode = Mode::Command;
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(row.contains("1 running"), "{row}");
        editor.mode = Mode::Normal;
        let push = editor
            .notifications
            .begin_progress(
                NotificationSource::Editor,
                "push",
                MessageContent::new("pushing commits"),
                ProgressPriority::UserInitiated,
                now,
            )
            .unwrap();
        editor
            .notifications
            .update_progress(push, MessageContent::new("pushing commits"), Some(40), now)
            .unwrap();
        let error = editor
            .publish_notification(Notice::new(
                NotificationSource::Editor,
                Severity::Error,
                "save failed",
            ))
            .unwrap();
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(
            row.contains("save failed")
                && row.contains("1 needs attention")
                && !row.contains("2 running"),
            "{row}"
        );
        editor.notifications.acknowledge(error).unwrap();
        editor.draw_commandline(&mut buffer);
        let row = render_text_rows(&buffer).pop().unwrap();
        assert!(
            row.contains("pushing commits (40%)") && !row.contains("2 running"),
            "{row}"
        );
    }

    #[test]
    fn ordinary_command_errors_are_transient_and_messages_is_discoverable() {
        let mut editor = editor(100, 24);
        let runtime = Runtime::new();
        assert!(editor
            .handle_command("DefinitelyNotACommand", &runtime)
            .is_empty());
        assert_eq!(
            editor.transient_message.as_ref().unwrap().severity,
            Severity::Error
        );
        assert_eq!(editor.notifications.records().count(), 0);
        assert_eq!(
            editor
                .notifications
                .counts(Instant::now())
                .needs_acknowledgment,
            0
        );
        assert_eq!(
            editor.handle_command("messages", &runtime),
            vec![Action::OpenMessages]
        );
        let entries = command_palette::entries(&editor.config.keys, &[]);
        assert!(entries
            .iter()
            .any(|entry| entry.action == Action::OpenMessages));
        let defaults: Config = toml::from_str(crate::assets::DEFAULT_CONFIG).unwrap();
        let Some(KeyAction::Nested(leader)) = defaults.keys.normal.get(" ") else {
            panic!("missing leader");
        };
        assert_eq!(
            leader.get("m"),
            Some(&KeyAction::Single(Action::OpenMessages))
        );
    }

    #[test]
    fn browser_searches_details_and_keeps_selection_when_messages_arrive() {
        let mut editor = editor(100, 24);
        let first = editor
            .publish_notification(
                Notice::new(NotificationSource::Editor, Severity::Error, "first")
                    .with_details("hidden diagnostic needle"),
            )
            .unwrap();
        editor.open_messages();
        assert_eq!(
            editor.message_browser.as_ref().unwrap().selected,
            Some(first)
        );
        editor
            .publish_notification(Notice::new(
                NotificationSource::Editor,
                Severity::Warning,
                "newer",
            ))
            .unwrap();
        editor.notification_presentation_changed();
        assert_eq!(
            editor.message_browser.as_ref().unwrap().selected,
            Some(first)
        );
        editor.handle_message_action(&MessageAction::Search);
        editor.handle_message_action(&MessageAction::Query("needle".to_string()));
        assert_eq!(editor.message_ids(Instant::now()), vec![first]);
        editor.handle_message_action(&MessageAction::EndSearch);
        editor.handle_message_action(&MessageAction::Acknowledge);
        assert!(!editor
            .notifications
            .get(first)
            .unwrap()
            .is_active(Instant::now()));
        editor.handle_message_action(&MessageAction::ClearInactive);
        assert!(editor.notifications.get(first).unwrap().is_dismissed());
    }

    #[test]
    fn list_navigation_preserves_detail_scroll_until_selection_changes() {
        let mut editor = editor(100, 24);
        for summary in ["older", "newer"] {
            editor
                .publish_notification(
                    Notice::new(NotificationSource::Editor, Severity::Error, summary)
                        .with_details("detail\n".repeat(40)),
                )
                .unwrap();
        }
        editor.open_messages();
        let ids = editor.message_ids(Instant::now());
        for (action, selected, scroll) in [
            (MessageAction::Previous, 0, 5),
            (MessageAction::Next, 1, 0),
            (MessageAction::Next, 1, 5),
            (MessageAction::Previous, 0, 0),
        ] {
            editor.handle_message_action(&MessageAction::ScrollTo(5));
            editor.handle_message_action(&action);
            let browser = editor.message_browser.as_ref().unwrap();
            assert_eq!(browser.selected, Some(ids[selected]));
            assert_eq!(browser.scroll, scroll);
        }
    }

    #[test]
    fn mouse_selects_message_details_without_acknowledging_or_editing() {
        for width in [100, 64] {
            let mut editor = editor(width, 24);
            let first = editor
                .publish_notification(
                    Notice::new(NotificationSource::Editor, Severity::Error, "first")
                        .with_details("selected message details"),
                )
                .unwrap();
            let newer = editor
                .publish_notification(Notice::new(
                    NotificationSource::Editor,
                    Severity::Warning,
                    "newer",
                ))
                .unwrap();
            editor.open_messages();
            editor.handle_message_action(&MessageAction::ScrollTo(5));

            // Click the second message's metadata line through the editor's modal route.
            let event = Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                row: 4,
                modifiers: KeyModifiers::NONE,
            });
            let Some(KeyAction::Single(Action::MessageHistory(action))) =
                editor.handle_event(&event).unwrap()
            else {
                panic!("message click did not reach the dialog");
            };
            editor.handle_message_action(&action);
            let browser = editor.message_browser.as_ref().unwrap();
            assert_eq!(browser.selected, Some(first));
            assert_eq!(browser.scroll, 0);
            assert!(editor
                .notifications
                .get(first)
                .unwrap()
                .is_active(Instant::now()));
            let rendered = (0..24)
                .map(|row| editor.test_render_row(row).unwrap())
                .collect::<String>();
            assert!(rendered.contains("selected message details"));
            assert_eq!(editor.current_buffer().contents(), "hello");

            // A notice may leave the active group after the click was rendered.
            let event = Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                row: 1,
                modifiers: KeyModifiers::NONE,
            });
            let Some(KeyAction::Single(Action::MessageHistory(action))) =
                editor.handle_event(&event).unwrap()
            else {
                panic!("message click did not reach the dialog");
            };
            editor.notifications.resolve(newer).unwrap();
            assert_eq!(editor.message_ids(Instant::now()), vec![first]);
            editor.handle_message_action(&action);
            assert_eq!(
                editor.message_browser.as_ref().unwrap().selected,
                Some(first)
            );
        }
    }

    struct RetainedDraft;
    impl Component for RetainedDraft {
        fn draw(&self, _buffer: &mut RenderBuffer) -> anyhow::Result<()> {
            Ok(())
        }
        fn is_sensitive_input(&self) -> bool {
            true
        }
        fn cursor_position(&self) -> Option<(usize, usize)> {
            Some((7, 3))
        }
    }

    #[test]
    fn browser_restores_the_exact_suspended_input_surface() {
        let mut editor = editor(100, 24);
        editor.current_dialog = Some(Box::new(RetainedDraft));
        editor.open_messages();
        assert!(editor.current_dialog.as_ref().unwrap().is_message_history());
        editor.close_messages();
        let restored = editor.current_dialog.as_ref().unwrap();
        assert!(restored.is_sensitive_input());
        assert_eq!(restored.cursor_position(), Some((7, 3)));
    }

    #[test]
    fn acknowledged_persistent_warning_is_not_republished_when_history_is_cleared() {
        let mut editor = editor(100, 24);
        editor.session_manager.set_warning(Some("snapshot failed"));
        editor.sync_persistent_notifications();
        let id = editor.session_notification.unwrap();
        editor.notifications.acknowledge(id).unwrap();
        editor.notifications.clear_inactive(Instant::now());
        editor.sync_persistent_notifications();
        assert_eq!(editor.notifications.records().len(), 0);
        editor.session_manager.set_warning(None);
        editor.sync_persistent_notifications();
        editor.session_manager.set_warning(Some("snapshot failed"));
        editor.sync_persistent_notifications();
        assert_ne!(editor.session_notification, Some(id));
        assert_eq!(editor.notifications.counts(Instant::now()).active, 1);
    }

    #[test]
    fn browser_renders_at_narrow_and_tiny_sizes_without_using_global_chrome() {
        for (width, height) in [(120, 30), (60, 16), (24, 8), (8, 4), (1, 1)] {
            let mut editor = editor(width, height);
            editor.set_legacy_message(Some("A long message with 界 and several words".to_string()));
            editor.open_messages();
            let mut buffer = RenderBuffer::new(width, height, &Style::default());
            editor
                .current_dialog
                .as_ref()
                .unwrap()
                .draw(&mut buffer)
                .unwrap();
            for row in render_text_rows(&buffer)
                .iter()
                .skip(height.saturating_sub(2))
            {
                assert!(row.trim().is_empty(), "{width}x{height}: {row}");
            }
        }
    }

    #[test]
    fn bottom_line_click_opens_history_over_a_workspace() {
        let mut editor = editor(100, 24);
        editor.report_issue("test".into(), "message; fix it".into());
        editor
            .workspace_manager
            .open("git".to_string(), plugin::WorkspaceConfig::default());
        let action = editor
            .handle_event(&Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 80,
                row: 23,
                modifiers: KeyModifiers::NONE,
            }))
            .unwrap();
        assert_eq!(action, Some(KeyAction::Single(Action::OpenMessages)));
    }
}
