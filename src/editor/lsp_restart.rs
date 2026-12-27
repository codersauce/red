//! `:LspRestart`, and the notice when a server keeps reporting the same problem.

use super::*;
use crate::lsp::{LspRequestSource, ServerRoute, StderrProblem};
use crate::notification::AttentionPolicy;

/// The notification key of everything a server keeps writing to stderr.
pub(super) fn problem_key(client_key: &str) -> String {
    format!("lsp:{client_key}:stderr")
}

/// `rust lsp`, or `eslint lsp and typescript lsp`.
fn describe(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("{name} lsp")).collect();
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

impl Editor {
    /// Names of the servers that open files use, for command completion.
    pub(super) fn open_server_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .buffer_manager
            .iter()
            .filter_map(|buffer| buffer.file.as_deref())
            .flat_map(|file| self.lsp.servers_for_file(file))
            .map(|route| route.name)
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Servers of the current file, or the one called `name` in every workspace.
    fn servers_to_restart(&self, name: Option<&str>) -> Result<Vec<ServerRoute>, String> {
        if !self.config.lsp.enabled {
            return Err("Language servers are disabled in the configuration".into());
        }
        let mut routes = Vec::new();
        if let Some(name) = name {
            for file in self
                .buffer_manager
                .iter()
                .filter_map(|buffer| buffer.file.as_deref())
            {
                routes.extend(self.lsp.servers_for_file(file));
            }
            routes.retain(|route| route.name == name);
            if routes.is_empty() {
                let names = self.open_server_names();
                return Err(if names.is_empty() {
                    format!("No open file uses a language server called {name:?}")
                } else {
                    format!(
                        "No open file uses a language server called {name:?}. In use: {}",
                        names.join(", ")
                    )
                });
            }
        } else {
            if let Some(file) = self.current_buffer().file.as_deref() {
                routes = self.lsp.servers_for_file(file);
            }
            if routes.is_empty() {
                return Err("No language server is configured for this file".into());
            }
        }
        routes.sort_unstable_by(|a, b| (&a.name, &a.key).cmp(&(&b.name, &b.key)));
        routes.dedup();
        Ok(routes)
    }

    pub(super) async fn restart_language_server(
        &mut self,
        name: Option<&str>,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let routes = match self.servers_to_restart(name) {
            Ok(routes) => routes,
            Err(reason) => {
                self.set_notification_message(Severity::Error, Some(reason));
                return Ok(());
            }
        };
        let keys: Vec<_> = routes.iter().map(|route| route.key.clone()).collect();

        // Files that were never shown have no server yet. They stay as they are,
        // unless the user names a server that they use.
        let current = self.buffer_manager.active_index();
        let mut documents = Vec::new();
        let mut uris = Vec::new();
        for (index, buffer) in self.buffer_manager.iter().enumerate() {
            let (Some(file), Ok(Some(uri))) = (&buffer.file, buffer.uri()) else {
                continue;
            };
            let is_shown = index == current || self.lsp_coordinator.is_document_opened(&uri);
            let servers = self.lsp.servers_for_file(file);
            if (name.is_some() || is_shown) && servers.iter().any(|route| keys.contains(&route.key))
            {
                documents.push((file.clone(), buffer.contents()));
                uris.push(uri);
            }
        }

        for key in &keys {
            self.remove_lsp_diagnostics(key);
            self.server_setup.forget(key);
            self.resolve_issues_below(&format!("lsp:{key}"));
        }
        let failures = self.lsp.restart(&keys, &documents).await;
        for uri in uris {
            self.lsp_coordinator.mark_document_opened(uri);
        }

        for failure in &failures {
            self.report_lsp_startup_failure(&failure.key, &failure.message);
        }
        let mut names: Vec<_> = routes
            .iter()
            .filter(|route| failures.iter().all(|failure| failure.key != route.key))
            .map(|route| route.name.clone())
            .collect();
        names.dedup();
        if let Some(failure) = failures.first() {
            let restarted = if names.is_empty() {
                String::new()
            } else {
                format!("Restarted {}. ", describe(&names))
            };
            let name = routes
                .iter()
                .find(|route| route.key == failure.key)
                .map_or("the", |route| &route.name);
            let reason = failure
                .message
                .strip_prefix(&format!("{name} "))
                .unwrap_or(&failure.message);
            self.set_notification_message(
                Severity::Error,
                Some(format!("{restarted}Could not restart {name} lsp: {reason}")),
            );
        } else {
            self.set_notification_message(
                Severity::Success,
                Some(format!("Restarted {}", describe(&names))),
            );
        }

        // Inlay hints and the like come from the old process until they are requested again.
        let view = self.event_snapshot();
        self.notify_viewport_changed(&view, "RestartLanguageServer", runtime)
            .await
    }

    /// Shows what a server keeps writing, or withdraws it once the server recovered.
    pub(super) fn report_server_problem(&mut self, client_key: &str, problem: &StderrProblem) {
        let key = format!("{}:{}", problem_key(client_key), problem.id);
        let Some(line) = &problem.line else {
            self.resolve_issue(&NotificationSource::Editor, &key);
            return;
        };
        let (name, short) = self.server_name_and_line(client_key, line);
        let summary = format!(":LspRestart {name} · {name} lsp keeps reporting: {short}");
        let details = format!(
            "The {name} language server has written this after every recent edit, so its answers may be out of date:\n\n{line}\n\n`:LspRestart {name}` starts it again. The messages of all servers are in the log."
        );
        self.report_issue_details(key, &summary, &details);
    }

    /// Says that there is no definition, and why if the server reports a problem. A server
    /// that could not load the project answers every question with nothing.
    pub(super) fn no_definition(&mut self, server: Option<&LspRequestSource>) -> Action {
        let mut message = "No definition found".to_string();
        let problem =
            server.and_then(|server| Some((&server.key, self.lsp.latest_problem(&server.key)?)));
        if let Some((key, line)) = problem {
            let (name, short) = self.server_name_and_line(key, &line);
            let details = format!("The {name} language server has written this:\n\n{line}");
            message = format!("{message} · {name} lsp reports: {short}");
            // The status line has no room for a long reason, so `:messages` keeps it.
            let notice = Notice::new(NotificationSource::Editor, Severity::Warning, &message)
                .with_details(details)
                .with_key(format!("lsp:no-definition:{key}"))
                .with_attention(AttentionPolicy::Quiet);
            if let Err(error) = self.publish_notification(notice) {
                log!("could not retain why there is no definition: {error}");
            }
        }
        Action::PrintWarning(message)
    }

    /// The configured name of a server, and its line without that name.
    fn server_name_and_line<'a>(
        &'a self,
        client_key: &'a str,
        line: &'a str,
    ) -> (&'a str, &'a str) {
        let name = self
            .config
            .lsp
            .servers
            .keys()
            .filter(|name| {
                client_key
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with(':'))
            })
            .max_by_key(|name| name.len())
            .map_or(client_key, String::as_str);
        // Many servers start their lines with their own name.
        let short = [format!("{name} lsp:"), format!("{name}:")]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix.as_str()))
            .map_or(line, str::trim_start);
        (name, short)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_listed_by_name() {
        let describe = |names: &[&str]| {
            super::describe(&names.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        assert_eq!(describe(&["rust"]), "rust lsp");
        assert_eq!(describe(&["a", "b", "c"]), "a lsp, b lsp and c lsp");
    }

    #[cfg(unix)]
    mod with_servers {
        use super::*;
        use std::path::Path;

        /// An editor with real servers from `tests/fixtures/restart_lsp.py`.
        struct Session {
            root: tempfile::TempDir,
            editor: Editor,
            screen: RenderBuffer,
            runtime: Runtime,
        }

        impl Session {
            fn new(servers: &[&str], files: &[(&str, &str)]) -> Self {
                let root = tempfile::tempdir().unwrap();
                fs::write(root.path().join(".root"), "").unwrap();
                let mut config = Config::from_user_toml_with_overrides("", &[]).unwrap();
                config.lsp.servers = servers
                    .iter()
                    .map(|name| ((*name).to_string(), server(root.path(), name)))
                    .collect();
                let buffers = files
                    .iter()
                    .map(|(name, text)| {
                        fs::write(root.path().join(name), text).unwrap();
                        Buffer::new(Some(path(root.path(), name)), (*text).to_string())
                    })
                    .collect();
                let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
                let mut editor =
                    Editor::with_size(lsp, 100, 12, config, Theme::default(), buffers).unwrap();
                editor.test_disable_terminal_output();
                let screen = RenderBuffer::new(100, 12, &editor.theme.style);
                Self {
                    root,
                    editor,
                    screen,
                    runtime: Runtime::new(),
                }
            }

            async fn started(servers: &[&str], files: &[(&str, &str)]) -> Self {
                let mut session = Self::new(servers, files);
                for index in 0..files.len() {
                    session
                        .editor
                        .ensure_buffer_lsp_opened(index)
                        .await
                        .unwrap();
                }
                let count = servers.len();
                session
                    .until(|editor| {
                        editor.diagnostics.len() == files.len()
                            && editor.diagnostics.values().all(|list| list.len() == count)
                    })
                    .await;
                session
            }

            fn path(&self, name: &str) -> String {
                path(self.root.path(), name)
            }

            fn switch(&self, name: &str, text: &str) {
                fs::write(self.root.path().join(name), text).unwrap();
            }

            async fn run(&mut self, action: Action) {
                self.editor
                    .execute(&action, &mut self.screen, &mut self.runtime)
                    .await
                    .unwrap();
            }

            async fn command(&mut self, command: &str) {
                self.run(Action::Command(command.into())).await;
            }

            async fn step(&mut self) {
                if let Some((message, method)) = self.editor.lsp.recv_response().await.unwrap() {
                    if let Some(action) = self.editor.handle_lsp_message(&message, method) {
                        self.editor
                            .execute_lsp_action(&action, &mut self.screen, &mut self.runtime)
                            .await
                            .unwrap();
                    }
                } else {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }

            async fn until(&mut self, done: impl Fn(&Editor) -> bool) {
                let deadline = Instant::now() + std::time::Duration::from_secs(20);
                while !done(&self.editor) {
                    assert!(
                        Instant::now() < deadline,
                        "message: {:?}, diagnostics: {:?}, events: {:#?}",
                        self.editor.last_error,
                        self.reports(),
                        self.events()
                    );
                    self.step().await;
                }
            }

            fn events(&self) -> Vec<Value> {
                fs::read_to_string(self.root.path().join("events.jsonl"))
                    .unwrap_or_default()
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect()
            }

            fn pids(&self, server: &str) -> Vec<i32> {
                self.events()
                    .iter()
                    .filter(|event| event["method"] == "start" && event["server"] == server)
                    .map(|event| event["pid"].as_i64().unwrap() as i32)
                    .collect()
            }

            /// Texts of the documents that the process `pid` got when they were opened.
            fn opened(&self, pid: i32) -> Vec<String> {
                let mut texts: Vec<_> = self
                    .events()
                    .iter()
                    .filter(|event| {
                        event["method"] == "textDocument/didOpen" && event["pid"] == pid
                    })
                    .map(|event| event["text"].as_str().unwrap().to_string())
                    .collect();
                texts.sort();
                texts
            }

            fn reports(&self) -> Vec<String> {
                let mut reports: Vec<_> = self
                    .editor
                    .diagnostics
                    .values()
                    .flatten()
                    .map(|diagnostic| diagnostic.message.clone())
                    .collect();
                reports.sort();
                reports
            }

            fn message(&self) -> &str {
                self.editor.last_error.as_deref().unwrap_or_default()
            }

            fn problems(&self) -> Vec<String> {
                let now = Instant::now();
                self.editor
                    .notifications
                    .records()
                    .filter(|record| record.is_active(now))
                    .map(|record| record.content.summary.clone())
                    .collect()
            }

            /// Waits for a second process of `server` and returns both ids.
            async fn restarted(&mut self, server: &str) -> [i32; 2] {
                let deadline = Instant::now() + std::time::Duration::from_secs(20);
                loop {
                    if let [old, new] = self.pids(server)[..] {
                        return [old, new];
                    }
                    assert!(Instant::now() < deadline, "{:#?}", self.events());
                    self.step().await;
                }
            }
        }

        fn path(root: &Path, name: &str) -> String {
            root.join(name).to_string_lossy().into_owned()
        }

        fn server(root: &Path, name: &str) -> crate::config::LanguageServerConfig {
            let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/restart_lsp.py");
            serde_json::from_value(json!({
                "command": "python3", "args": [script, name, root],
                "language_id": "text", "file_extensions": ["restart"],
                "root_markers": [".root"],
            }))
            .unwrap()
        }

        fn is_running(pid: i32) -> bool {
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
        }

        #[tokio::test]
        async fn a_restart_opens_every_file_with_its_unsaved_text() {
            let files = [("a.restart", "one\n"), ("b.restart", "two\n")];
            let mut session = Session::started(&["alpha"], &files).await;
            session.run(Action::InsertString("new ".into())).await;
            let before = session.editor.current_buffer().contents();

            session.command("LspRestart").await;
            assert_eq!(session.message(), "Restarted alpha lsp");
            let [old, new] = session.restarted("alpha").await;
            assert!(!is_running(old));
            session.until(|editor| editor.diagnostics.len() == 2).await;

            let report = format!("alpha {new}");
            assert_eq!(session.reports(), [report.clone(), report]);
            assert_eq!(session.opened(new), ["new one\n", "two\n"]);
            assert_eq!(session.editor.current_buffer().contents(), before);
            assert!(session.editor.current_buffer().is_dirty());
            assert_eq!(
                fs::read_to_string(session.path("a.restart")).unwrap(),
                "one\n"
            );

            // The next edit continues from the text that the new process has.
            session.run(Action::InsertString("er".into())).await;
            let edited = session.editor.current_buffer().contents();
            let deadline = Instant::now() + std::time::Duration::from_secs(20);
            while !session.events().iter().any(|event| {
                event["pid"] == new
                    && event["method"] == "textDocument/didChange"
                    && event["text"] == edited
            }) {
                assert!(Instant::now() < deadline, "{:#?}", session.events());
                session.step().await;
            }
        }

        #[tokio::test]
        async fn a_stuck_server_is_ended_and_its_requests_fail_quietly() {
            let mut session = Session::started(&["alpha"], &[("a.restart", "one\n")]).await;
            session.switch("alpha.stuck", "");
            session.run(Action::Hover).await;
            assert!(session.editor.pending_hover.is_some());

            let started = Instant::now();
            session.command("LspRestart alpha").await;
            assert!(started.elapsed() < std::time::Duration::from_secs(8));
            assert_eq!(session.reports(), Vec::<String>::new());
            fs::remove_file(session.root.path().join("alpha.stuck")).unwrap();
            let [old, new] = session.restarted("alpha").await;
            assert!(!is_running(old));

            session
                .until(|editor| editor.pending_hover.is_none() && !editor.diagnostics.is_empty())
                .await;
            assert_eq!(session.reports(), [format!("alpha {new}")]);
            assert_eq!(session.message(), "Restarted alpha lsp");
            session.run(Action::Hover).await;
            session.until(|editor| editor.pending_hover.is_none()).await;
        }

        #[tokio::test]
        async fn late_answers_of_the_old_process_are_dropped() {
            let mut session = Session::started(&["alpha"], &[("a.restart", "one\n")]).await;
            session.switch("alpha.late", "");
            session.run(Action::Hover).await;
            session.command("LspRestart").await;
            let [old, new] = session.restarted("alpha").await;
            let events = session.events();
            assert!(
                events
                    .iter()
                    .any(|event| event["pid"] == old && event["method"] == "shutdown"),
                "the old process answered before it ended"
            );

            session.until(|editor| !editor.diagnostics.is_empty()).await;
            for _ in 0..20 {
                session.step().await;
            }
            assert_eq!(session.reports(), [format!("alpha {new}")]);
            assert!(session.editor.current_dialog.is_none());
            assert_eq!(session.message(), "Restarted alpha lsp");
        }

        #[tokio::test]
        async fn a_crashed_server_starts_again() {
            let mut session = Session::started(&["alpha"], &[("a.restart", "one\n")]).await;
            session.switch("alpha.crash", "");
            session.run(Action::InsertString("new ".into())).await;
            let file = session.path("a.restart");
            session
                .until(|editor| editor.lsp.server_status_for_file(&file) == "failed")
                .await;
            assert!(
                session.message().contains(":LspRestart"),
                "{}",
                session.message()
            );
            assert_eq!(session.problems().len(), 1);

            fs::remove_file(session.root.path().join("alpha.crash")).unwrap();
            session.command("LspRestart").await;
            assert_eq!(session.message(), "Restarted alpha lsp");
            assert_eq!(session.problems(), Vec::<String>::new());
            let [_, new] = session.restarted("alpha").await;
            session
                .until(|editor| editor.lsp.server_status_for_file(&file) == "ready")
                .await;
            session.until(|editor| !editor.diagnostics.is_empty()).await;
            assert_eq!(session.opened(new), ["new one\n"]);
        }

        #[tokio::test]
        async fn a_server_that_never_started_can_be_started() {
            let mut session = Session::new(&["alpha"], &[("a.restart", "one\n")]);
            let missing = session.path("missing");
            let mut lsp = session.editor.config.lsp.clone();
            lsp.servers.get_mut("alpha").unwrap().command = missing.clone();
            session.editor.lsp = Box::new(crate::lsp::LspManager::new(lsp));
            session.editor.ensure_buffer_lsp_opened(0).await.unwrap();
            session.command("LspRestart").await;
            assert!(
                session
                    .message()
                    .starts_with("Could not restart alpha lsp: failed to start"),
                "{}",
                session.message()
            );
            assert!(session.message().contains(&missing));
            assert_eq!(session.problems().len(), 1);

            let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|folder| folder.join("python3"))
                .find(|python| python.exists())
                .unwrap();
            std::os::unix::fs::symlink(python, &missing).unwrap();
            session.command("LspRestart").await;
            assert_eq!(session.message(), "Restarted alpha lsp");
            assert_eq!(session.problems(), Vec::<String>::new());
            session.until(|editor| !editor.diagnostics.is_empty()).await;
        }

        #[tokio::test]
        async fn one_of_two_servers_restarts_by_name() {
            let mut session = Session::started(&["alpha", "beta"], &[("a.restart", "one\n")]).await;
            let beta = session.pids("beta");
            session.command("LspRestart alpha").await;
            assert_eq!(session.message(), "Restarted alpha lsp");
            assert_eq!(session.reports(), [format!("beta {}", beta[0])]);
            let [_, new] = session.restarted("alpha").await;
            session
                .until(|editor| editor.diagnostics.values().all(|list| list.len() == 2))
                .await;
            assert_eq!(
                session.reports(),
                [format!("alpha {new}"), format!("beta {}", beta[0])]
            );
            assert_eq!(session.pids("beta"), beta);
            assert_eq!(session.opened(beta[0]), ["one\n"]);

            session.command("LspRestart").await;
            assert_eq!(session.message(), "Restarted alpha lsp and beta lsp");
            assert_eq!(session.editor.open_server_names(), ["alpha", "beta"]);
            session.restarted("beta").await;
        }

        #[tokio::test]
        async fn a_restart_by_name_leaves_files_of_other_servers_alone() {
            let files = [("a.restart", "one\n"), ("b.other", "two\n")];
            let mut session = Session::new(&["alpha", "beta"], &files);
            let mut lsp = session.editor.config.lsp.clone();
            lsp.servers.get_mut("beta").unwrap().file_extensions = vec!["other".into()];
            session.editor.lsp = Box::new(crate::lsp::LspManager::new(lsp));
            session.command("LspRestart alpha").await;
            assert_eq!(session.message(), "Restarted alpha lsp");
            session.until(|editor| editor.diagnostics.len() == 1).await;
            assert!(session.pids("beta").is_empty());

            // The file still opens once it is shown.
            session.editor.ensure_buffer_lsp_opened(1).await.unwrap();
            session.until(|editor| editor.diagnostics.len() == 2).await;
            assert_eq!(session.opened(session.pids("beta")[0]), ["two\n"]);
        }

        #[tokio::test]
        async fn requests_that_wait_for_a_starting_server_end_with_it() {
            let mut session = Session::new(&["alpha"], &[("a.restart", "one\n")]);
            session.switch("alpha.starting", "");
            session.editor.ensure_buffer_lsp_opened(0).await.unwrap();
            session.run(Action::Hover).await;
            assert!(session.editor.pending_hover.is_some());
            while !session
                .events()
                .iter()
                .any(|event| event["method"] == "initialize")
            {
                session.step().await;
            }

            fs::remove_file(session.root.path().join("alpha.starting")).unwrap();
            session.command("LspRestart").await;
            session
                .until(|editor| editor.pending_hover.is_none() && !editor.diagnostics.is_empty())
                .await;
            for _ in 0..20 {
                session.step().await;
            }
            assert!(session.editor.current_dialog.is_none());
            let events = session.events();
            assert!(events
                .iter()
                .all(|event| event["method"] != "textDocument/hover"));
        }

        #[tokio::test]
        async fn a_restart_ends_the_progress_of_the_old_process() {
            let mut session = Session::started(&["alpha"], &[("a.restart", "one\n")]).await;
            session
                .editor
                .lsp
                .restart(
                    &[session
                        .editor
                        .lsp
                        .servers_for_file(&session.path("a.restart"))[0]
                        .key
                        .clone()],
                    &[],
                )
                .await;
            let Some((InboundMessage::Notification(ParsedNotification::Progress(progress)), _)) =
                session.editor.lsp.recv_response().await.unwrap()
            else {
                panic!("the progress did not end");
            };
            assert_eq!(progress.kind.as_deref(), Some("end"));
            assert_eq!(progress.lsp_client.unwrap().name, "alpha");
        }

        #[tokio::test]
        async fn a_restart_without_a_server_says_why() {
            let mut session = Session::new(&["alpha"], &[("a.restart", "one\n"), ("b.txt", "")]);
            session.command("LspRestart rust").await;
            assert_eq!(
                session.message(),
                "No open file uses a language server called \"rust\". In use: alpha"
            );
            session.editor.select_buffer(1);
            session.command("LspRestart").await;
            assert_eq!(
                session.message(),
                "No language server is configured for this file"
            );
            session.editor.config.lsp.enabled = false;
            session.command("LspRestart").await;
            assert!(session.message().contains("disabled"));
            assert_eq!(session.events(), Vec::<Value>::new());
        }

        #[tokio::test]
        async fn an_empty_answer_comes_with_the_problem_that_the_server_reports() {
            let files = [("a.restart", "one\n")];
            let mut session = Session::new(&["alpha"], &files);
            session.switch("alpha.problem", "discover failed: no lock file");
            session.editor.ensure_buffer_lsp_opened(0).await.unwrap();
            let key = session
                .editor
                .lsp
                .servers_for_file(&session.path("a.restart"))[0]
                .key
                .clone();
            session
                .until(|editor| editor.lsp.latest_problem(&key).is_some())
                .await;

            session.run(Action::GoToDefinition).await;
            session.until(|editor| editor.last_error.is_some()).await;
            let message = session.editor.last_error.take().unwrap();
            let expected = "No definition found · alpha lsp reports: discover failed: no lock file";
            assert!(message.starts_with(expected), "{message}");
            let kept = session.editor.notifications.records().last().unwrap();
            assert_eq!(kept.content.summary, message);
            let details = kept.content.details.as_deref().unwrap();
            assert!(
                details.contains("discover failed: no lock file"),
                "{details}"
            );
            assert!(!kept.needs_acknowledgment(std::time::Instant::now()));

            // A new process that loads the project has nothing to report.
            fs::remove_file(session.root.path().join("alpha.problem")).unwrap();
            session.command("LspRestart").await;
            session.restarted("alpha").await;
            session.editor.last_error = None;
            session.run(Action::GoToDefinition).await;
            session.until(|editor| editor.last_error.is_some()).await;
            let message = session.editor.last_error.take();
            assert_eq!(message.as_deref(), Some("No definition found"));
        }

        #[tokio::test]
        async fn a_repeated_problem_stays_until_the_server_restarts_or_recovers() {
            let mut session = Session::started(&["alpha"], &[("a.restart", "one\n")]).await;
            let key = session
                .editor
                .lsp
                .servers_for_file(&session.path("a.restart"))[0]
                .key
                .clone();
            let line = format!("alpha lsp: store refused at /{}", "long/".repeat(40));
            let problem = |line: Option<&str>| InboundMessage::ServerProblem {
                key: key.clone(),
                problem: StderrProblem {
                    id: "store refused".into(),
                    line: line.map(str::to_string),
                },
            };
            let summary = ":LspRestart alpha · alpha lsp keeps reporting: store refused at /long/";

            session
                .editor
                .handle_lsp_message(&problem(Some(&line)), None);
            let problems = session.problems();
            assert!(
                problems.len() == 1 && problems[0].starts_with(summary),
                "{problems:?}"
            );
            let details = session
                .editor
                .notifications
                .records()
                .find_map(|record| record.content.details.clone())
                .unwrap();
            assert!(details.contains(&line));

            session.editor.handle_lsp_message(&problem(None), None);
            assert_eq!(session.problems(), Vec::<String>::new());

            session
                .editor
                .handle_lsp_message(&problem(Some(&line)), None);
            assert_eq!(session.problems().len(), 1);
            session.command("LspRestart").await;
            assert_eq!(session.problems(), Vec::<String>::new());
        }
    }
}
