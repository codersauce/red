use super::*;
use crate::{
    agent_backend::{
        events::{Completion, QueryKind, ReplyBody, TurnEnd},
        ids::QueryId,
        ledger::Ledger,
        testing::{assert_turn_discipline, open_scripted},
        types::{ModelResult, ModelSelection},
    },
    agent_tools::{editor_tool_channel, terminal_gate, EditorToolCall, PendingEditorTool},
};
use serde_json::{json, Value};
use std::time::Duration;

struct Rig {
    dir: tempfile::TempDir,
    backend: Ledger<OmpBackend>,
    tools: mpsc::Receiver<PendingEditorTool>,
    trace: Vec<Event>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("omp");
        crate::test_program::write_program(&script, include_str!("tests/cli.py"));
        let config = AgentConfig {
            backend: BackendKind::Omp,
            omp_command: Some(script.to_string_lossy().into()),
            ..Default::default()
        };
        let (tx, tools) = editor_tool_channel(4);
        let (codex, _) = open_scripted();
        let mut backend = OmpBackend::new(&config, EditorToolHost::new(tx), codex);
        backend.launch.session_dir = Some(dir.path().join("sessions"));
        Self {
            dir,
            backend: Ledger::new(backend),
            tools,
            trace: Vec::new(),
        }
    }

    async fn next(&mut self) -> Event {
        let event = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(event) = self.backend.poll() {
                    return event;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("mock oh-my-pi did not respond");
        self.trace.push(event.clone());
        event
    }

    async fn open(&mut self) -> SessionId {
        self.backend.new_session(self.dir.path(), None).unwrap();
        let event = self.next().await;
        let Event::Session(SessionEvent::Created { session }) = event else {
            panic!("{event:?}")
        };
        assert!(matches!(
            self.next().await,
            Event::Session(SessionEvent::ModelChanged { .. })
        ));
        session
    }

    fn prompt(&mut self, session: &SessionId, text: &str) -> TurnId {
        let id = TurnId::mint();
        self.backend
            .prompt(
                session,
                id,
                Prompt {
                    text: text.into(),
                    context: None,
                    recap: None,
                    images: Vec::new(),
                },
            )
            .unwrap();
        id
    }

    async fn tool(&mut self) -> PendingEditorTool {
        timeout(Duration::from_secs(10), self.tools.recv())
            .await
            .expect("no call from the mock oh-my-pi")
            .unwrap()
    }

    /// The last message of the agent.
    fn answer(&self) -> String {
        let mut events = self.trace.iter().rev();
        let text = events.find_map(|event| match event {
            Event::Turn(TurnEvent {
                kind: TurnEventKind::MessageDone(text),
                ..
            }) => Some(text.clone()),
            _ => None,
        });
        text.unwrap()
    }

    async fn end(&mut self, id: TurnId) -> TurnEnd {
        loop {
            if let Event::Turn(crate::agent_backend::events::TurnEvent {
                turn,
                kind: TurnEventKind::End(outcome),
                ..
            }) = self.next().await
            {
                assert_eq!(turn, id);
                return outcome;
            }
        }
    }
}

#[tokio::test]
async fn omp_streams_a_reply_and_runs_a_host_tool() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "hello");
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));

    let id = rig.prompt(&session, "write");
    let call = timeout(Duration::from_secs(10), rig.tools.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(call.request.session_id, session);
    assert_eq!(call.request.turn, Some(id));
    assert!(matches!(
        call.request.call,
        EditorToolCall::WriteFile {
            expected_revision: 2,
            content,
            ..
        } if content == "edit"
    ));
    call.response.send(Ok(json!({"saved": false}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn omp_asks_before_a_native_command() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "ask");
    let call = timeout(Duration::from_secs(10), rig.tools.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        call.request.call,
        EditorToolCall::ApproveNative { .. }
    ));
    call.response.send(Ok(json!({"approved": true}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    assert_turn_discipline(&rig.trace);

    let id = rig.prompt(&session, "ask");
    let call = timeout(Duration::from_secs(10), rig.tools.recv())
        .await
        .unwrap()
        .unwrap();
    call.response.send(Ok(json!({"approved": false}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
}

/// Answers the question for the user's terminals.
async fn list_shell(rig: &mut Rig, shell: &str) {
    let call = rig.tool().await;
    assert!(matches!(
        call.request.call,
        EditorToolCall::ListTerminals {}
    ));
    let list = json!({"the_users": [{"terminal": "@shell", "folder": "/work", "shell": shell}]});
    call.response.send(Ok(list)).unwrap();
}

#[tokio::test]
async fn omp_patterns_count_for_a_line_as_the_users_shell_reads_it() {
    if !terminal_gate::AVAILABLE {
        return;
    }
    let mut rig = Rig::new();
    let own = json!([
        {"match": "git push*", "approval": "deny"},
        {"match": "npm publish*", "approval": "prompt"},
    ]);
    // A project can't lift the user's own rule.
    let mut all = vec![json!({"match": "git push*", "approval": "allow"})];
    all.extend(own.as_array().unwrap().clone());
    let settings = json!({
        "effective": {"tools.approvalMode": "yolo", "bash.patterns": all},
        "global": {"bash.patterns": own},
    });
    std::fs::write(rig.dir.path().join("settings.json"), settings.to_string()).unwrap();
    let session = rig.open().await;
    const UNSURE: &str = "how your shell reads";
    const HARM: &str = "as another user";
    const RULE: &str = "rule `npm publish*` asks";
    // The shell, the line, and what the question says. `None` is a refusal.
    for (shell, line, question) in [
        ("fish", "cargo test", Some(&[][..])),
        ("fish", r"s\x75do a", Some(&[UNSURE, HARM][..])),
        ("zsh", "cargo test # b", Some(&[UNSURE][..])),
        ("bash", "cargo test # b", Some(&[][..])),
        ("tcsh", "cargo test", Some(&[UNSURE][..])),
        ("fish", r"npm publis\x68", Some(&[UNSURE, RULE][..])),
        ("bash", "npm >f publish", Some(&[RULE][..])),
        ("fish", r"git p\x75sh", None),
        ("zsh", "ls # ; git push", None),
        ("bash", "git >f push", None),
        ("bash", r"ls \ # ; git push", None),
        ("tcsh", "git push", None),
    ] {
        let turn = rig.prompt(&session, &format!("terminal @shell {line}"));
        list_shell(&mut rig, shell).await;
        let Some(question) = question else {
            assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
            assert!(rig.tools.try_recv().is_err(), "{shell}: {line}");
            let answer = rig.answer();
            assert!(answer.contains("rule `git push*` denies this"), "{answer}");
            continue;
        };
        let mut call = rig.tool().await;
        if !question.is_empty() {
            let EditorToolCall::ApproveNative { message, .. } = &call.request.call else {
                panic!("{shell}: {line}: {:?}", call.request.call);
            };
            for part in question {
                assert!(message.contains(part), "{shell}: {line}: {message}");
            }
            call.response.send(Ok(json!({"approved": true}))).unwrap();
            call = rig.tool().await;
        }
        let EditorToolCall::RunInTerminal { read_for, .. } = &call.request.call else {
            panic!("{shell}: {line}: {:?}", call.request.call);
        };
        assert_eq!(read_for.as_deref(), Some(shell));
        let result = json!({"ok": true, "status": "exited", "exit_code": 0});
        call.response.send(Ok(result)).unwrap();
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    }
}

#[tokio::test]
async fn omp_commands_in_a_terminal_follow_the_users_approval_settings() {
    if !terminal_gate::AVAILABLE {
        return;
    }
    let mut rig = Rig::new();
    let path = rig.dir.path().join("settings.json");
    let session = rig.open().await;
    let layers = |mode: &str, global: Value| {
        let mut effective = json!({"tools.approvalMode": mode, "bash.patterns": [
            {"match": "git push*", "approval": "allow"},
        ]});
        let own = global.as_array().unwrap().clone();
        let all = effective["bash.patterns"].as_array_mut().unwrap();
        all.extend(own);
        json!({"effective": effective, "global": {"bash.patterns": global}}).to_string()
    };
    let rules = json!([
        {"match": "git push*", "approval": "deny"},
        {"match": "npm publish*", "approval": "prompt"},
    ]);
    let yolo = layers("yolo", rules.clone());
    let write = layers("write", rules);
    const RULE: Option<&str> = Some("Your oh-my-pi rule `npm publish*` asks before this.");
    const DOUBT: Option<&str> = Some("Red could not check this against your oh-my-pi rules.");
    const ONCE: Option<&str> = Some("Let oh-my-pi run this in a terminal you can watch?");
    const HARM: Option<&str> = Some("It can delete files or run as another user.");
    // The settings from here on, the command, and what the question says.
    for (settings, command, question) in [
        (None, "rm -rf build", None),
        (None, "@shell cargo test", None),
        (None, "@shell rm -rf build", HARM),
        (Some(yolo.as_str()), "cargo test", None),
        (None, "npm publish", RULE),
        (None, "npm publish", RULE),
        (None, "@shell npm publish", RULE),
        (None, "make $TARGET", DOUBT),
        (Some(write.as_str()), "cargo test", ONCE),
        (None, "cargo test", None),
        (None, "@shell cargo test", None),
        (Some(""), "cargo build", DOUBT),
        (None, "@shell cargo build", DOUBT),
    ] {
        if let Some(settings) = settings {
            std::fs::write(&path, settings).unwrap();
        }
        let turn = rig.prompt(&session, &format!("terminal {command}"));
        if command.contains('@') {
            list_shell(&mut rig, "bash").await;
        }
        let mut call = rig.tool().await;
        let line = command.trim_start_matches("@shell ");
        if let Some(question) = question {
            let EditorToolCall::ApproveNative {
                message,
                command: shown,
                ..
            } = &call.request.call
            else {
                panic!("{command}: {:?}", call.request.call);
            };
            assert!(message.contains(question), "{command}: {message}");
            assert_eq!(shown.as_deref(), Some(line));
            call.response.send(Ok(json!({"approved": true}))).unwrap();
            call = rig.tool().await;
        }
        let EditorToolCall::RunInTerminal { command: run, .. } = &call.request.call else {
            panic!("{command}: {:?}", call.request.call);
        };
        assert_eq!(run, line);
        let result = json!({"ok": true, "status": "exited", "exit_code": 1});
        call.response.send(Ok(result)).unwrap();
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
        // A command that failed is a result, not a failed tool.
        assert!(rig.answer().starts_with("{"), "{}", rig.answer());
    }

    std::fs::write(&path, yolo).unwrap();
    for command in ["git push", "@shell make && git push"] {
        let turn = rig.prompt(&session, &format!("terminal {command}"));
        if command.contains('@') {
            list_shell(&mut rig, "bash").await;
        }
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
        assert!(rig.tools.try_recv().is_err(), "{command}");
        let answer = rig.answer();
        assert!(answer.starts_with("error: "), "{answer}");
        assert!(answer.contains("oh-my-pi rule `git push*` denies this"));
    }
    let command = crate::agent_backend::types::TerminalCommand {
        command: "ls".into(),
        directory: rig.dir.path().into(),
        cols: 80,
        rows: 24,
    };
    assert!(matches!(
        rig.backend.run_in_terminal(&session, command),
        Ok(AgentProgram::RunByRed)
    ));
}

#[tokio::test]
async fn omp_stop_ends_the_turn() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "stop");
    loop {
        if matches!(
            rig.next().await,
            Event::Turn(crate::agent_backend::events::TurnEvent {
                kind: TurnEventKind::Accepted,
                ..
            })
        ) {
            break;
        }
    }
    rig.backend.stop(&session, id).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Stopped);
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn omp_keeps_tools_working_when_stop_is_refused() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "hold");
    loop {
        if matches!(
            rig.next().await,
            Event::Turn(crate::agent_backend::events::TurnEvent {
                kind: TurnEventKind::Accepted,
                ..
            })
        ) {
            break;
        }
    }
    rig.backend.stop(&session, id).unwrap();
    loop {
        if matches!(
            rig.next().await,
            Event::Turn(crate::agent_backend::events::TurnEvent {
                kind: TurnEventKind::StopFailed { .. },
                ..
            })
        ) {
            break;
        }
    }
    let call = timeout(Duration::from_secs(10), rig.tools.recv())
        .await
        .expect("a refused stop must leave the turn able to use editor tools")
        .unwrap();
    call.response.send(Ok(json!({"saved": false}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
}

#[tokio::test]
async fn omp_rejects_an_oversized_prompt_without_dropping_the_session() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = TurnId::mint();
    rig.backend
        .prompt(
            &session,
            id,
            Prompt {
                text: "x".repeat(super::launch::LOGICAL_LIMIT),
                context: None,
                recap: None,
                images: Vec::new(),
            },
        )
        .unwrap();
    let TurnEnd::Failed(failure) = rig.end(id).await else {
        panic!("an oversized prompt must fail the turn")
    };
    assert!(failure.message.contains("too large"), "{}", failure.message);

    let id = rig.prompt(&session, "hello");
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
}

#[tokio::test]
async fn omp_reports_a_rejected_prompt_and_an_old_binary() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "reject");
    let TurnEnd::Failed(failure) = rig.end(id).await else {
        panic!("rejected prompt must fail the turn")
    };
    assert!(failure.message.contains("nope"), "{}", failure.message);

    let mut old = Rig::new();
    std::fs::write(old.dir.path().join("version"), "omp/19.8.15").unwrap();
    old.backend.new_session(old.dir.path(), None).unwrap();
    let Event::Session(SessionEvent::CreateFailed { message }) = old.next().await else {
        panic!("an old oh-my-pi must not start")
    };
    assert!(message.contains("or newer"), "{message}");
}

#[tokio::test]
async fn omp_lists_models_and_rejects_a_bad_thinking_level() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = QueryId(1);
    rig.backend.list_models(id).unwrap();
    loop {
        if let Event::Reply {
            id: reply,
            kind: QueryKind::ListModels,
            result,
        } = rig.next().await
        {
            assert_eq!(reply, id);
            let ReplyBody::Model(ModelResult::Catalog(models)) = result.unwrap() else {
                panic!("model list")
            };
            assert_eq!(models[0].model, "test/test-model");
            assert_eq!(
                models[0]
                    .supported_reasoning_efforts
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|effort| effort.reasoning_effort.as_str())
                    .collect::<Vec<_>>(),
                ["low", "high"]
            );
            break;
        }
    }
    let id = QueryId(2);
    rig.backend
        .set_model(
            id,
            &session,
            ModelSelection {
                model: "test/test-model".into(),
                effort: Some("turbo".into()),
            },
        )
        .unwrap();
    loop {
        if let Event::Reply {
            id: reply, result, ..
        } = rig.next().await
        {
            assert_eq!(reply, id);
            assert!(result.unwrap_err().contains("thinking"));
            break;
        }
    }
}

#[tokio::test]
async fn omp_reports_each_message_of_a_reply() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    rig.prompt(&session, "talk");
    let mut messages = Vec::new();
    loop {
        if let Event::Turn(event) = rig.next().await {
            match event.kind {
                TurnEventKind::MessageDone(text) => messages.push(text),
                TurnEventKind::End(_) => break,
                _ => {}
            }
        }
    }
    assert_eq!(messages, ["Let me look.", "Done."]);
}

#[tokio::test]
async fn omp_yield_keeps_the_turn_open_until_the_session_settles() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "yield");
    let call = timeout(Duration::from_secs(10), rig.tools.recv())
        .await
        .expect("a yield must still accept a host tool")
        .unwrap();
    call.response.send(Ok(json!({"saved": false}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    let id = rig.prompt(&session, "hello");
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
}

#[tokio::test]
async fn omp_cancels_a_host_tool_left_open_when_the_turn_ends() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "late");
    let call = timeout(Duration::from_secs(10), rig.tools.recv())
        .await
        .expect("late tool")
        .unwrap();
    std::fs::write(rig.dir.path().join("end-late"), "").unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    call.response.send(Ok(json!({"saved": false}))).unwrap();
    let marker = rig.dir.path().join("late-result");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "late tool result missing"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "error");
}

#[tokio::test]
async fn omp_resumes_a_session_stored_in_a_workspace_folder() {
    let mut rig = Rig::new();
    let id = "55555555-5555-4555-8555-555555555555";
    let folder = rig.dir.path().join("sessions").join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let cwd = rig.dir.path().canonicalize().unwrap();
    std::fs::write(
        folder.join(format!("2026-01-01_{id}.jsonl")),
        format!(
            "{{\"type\":\"session\",\"id\":\"{id}\",\"cwd\":{}}}\n\
             {{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{{\"role\":\"user\",\"content\":\"hello\"}}}}\n\
             {{\"type\":\"custom\",\"id\":\"c1\",\"parentId\":\"u1\"}}\n\
             {{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"c1\",\"message\":{{\"role\":\"assistant\",\"content\":\"world\"}}}}\n",
            serde_json::to_string(&cwd.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    rig.backend
        .restore(
            rig.dir.path(),
            &crate::agent_backend::ids::SavedSession {
                backend: BackendKind::Omp,
                session: SessionId::from_raw(id.to_string()),
                contract: None,
                model: None,
            },
        )
        .unwrap();
    loop {
        if let Event::Session(SessionEvent::Restored { history, .. }) = rig.next().await {
            assert_eq!(history.turns.len(), 1);
            break;
        }
    }
}

#[tokio::test]
async fn omp_cancels_only_the_targeted_host_tool() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "pair");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(Some(call)) = timeout(Duration::from_millis(20), rig.tools.recv()).await {
            call.response.send(Ok(json!({"saved": false}))).unwrap();
        }
        if let Some(Event::Turn(crate::agent_backend::events::TurnEvent {
            turn,
            kind: TurnEventKind::End(outcome),
            ..
        })) = rig.backend.poll()
        {
            assert_eq!(turn, id);
            assert_eq!(outcome, TurnEnd::Completed(Completion::EndTurn));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "paired tools did not finish"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn omp_restores_a_session_written_in_the_session_dir() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "hello");
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    rig.backend.close(&session).unwrap();
    std::fs::write(
        rig.dir.path().join("model"),
        "openrouter/openai/gpt-4o:extended",
    )
    .unwrap();

    let script = rig.dir.path().join("omp");
    let config = AgentConfig {
        backend: BackendKind::Omp,
        omp_command: Some(script.to_string_lossy().into()),
        ..Default::default()
    };
    let (tx, _tools) = editor_tool_channel(4);
    let (codex, _) = open_scripted();
    let mut backend = OmpBackend::new(&config, EditorToolHost::new(tx), codex);
    backend.launch.session_dir = Some(rig.dir.path().join("sessions"));
    let mut reopened = Rig {
        dir: tempfile::tempdir().unwrap(),
        backend: Ledger::new(backend),
        tools: _tools,
        trace: Vec::new(),
    };
    let query = QueryId(3);
    reopened
        .backend
        .list_sessions(
            query,
            crate::agent_backend::types::SessionQuery {
                cwd: rig.dir.path().to_path_buf(),
                scope: crate::agent_backend::types::SessionScope::Workspace,
                query: String::new(),
                exclude_session_id: None,
                search_contents: false,
            },
        )
        .unwrap();
    loop {
        if let Event::Reply { id, result, .. } = reopened.next().await {
            assert_eq!(id, query);
            let crate::agent_backend::events::ReplyBody::Sessions(page) = result.unwrap() else {
                panic!("session list")
            };
            assert_eq!(page.sessions[0].id, session.as_str());
            break;
        }
    }
    reopened
        .backend
        .restore(
            rig.dir.path(),
            &crate::agent_backend::ids::SavedSession {
                backend: BackendKind::Omp,
                session: session.clone(),
                contract: None,
                model: Some(ModelSelection {
                    model: "openrouter/openai/gpt-4o:extended".into(),
                    effort: None,
                }),
            },
        )
        .unwrap();
    loop {
        if let Event::Session(SessionEvent::Restored {
            session: restored,
            history,
        }) = reopened.next().await
        {
            assert_eq!(restored, session);
            assert!(!history.turns.is_empty());
            break;
        }
    }
}

#[tokio::test]
async fn omp_restores_a_model_id_that_contains_a_slash() {
    let mut rig = Rig::new();
    std::fs::write(
        rig.dir.path().join("model"),
        "openrouter/openai/gpt-4o:extended",
    )
    .unwrap();
    rig.backend
        .default_model(QueryId(4), rig.dir.path())
        .unwrap();
    loop {
        if let Event::Reply { result, .. } = rig.next().await {
            let ModelResult::Default(model) = (match result.unwrap() {
                ReplyBody::Model(model) => model,
                other => panic!("{other:?}"),
            }) else {
                panic!("default model")
            };
            assert_eq!(model.model, "openrouter/openai/gpt-4o:extended");
            break;
        }
    }
}

#[tokio::test]
async fn omp_live_native_write_waits_for_approval() {
    if std::env::var_os("RED_OMP_LIVE").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("approval-probe.txt");
    let ask = dir.path().join("always-ask.yml");
    std::fs::write(&ask, "tools:\n  approvalMode: always-ask\n").unwrap();
    let wrapper = dir.path().join("omp");
    let omp = crate::utils::find_executable("omp").expect("omp");
    crate::test_program::write_program(
        &wrapper,
        format!(
            "#!/bin/sh\nexec {} --config {} \"$@\"\n",
            omp.display(),
            ask.display()
        ),
    );
    let config = AgentConfig {
        backend: BackendKind::Omp,
        omp_command: Some(wrapper.to_string_lossy().into()),
        ..Default::default()
    };
    let (tx, mut tools) = editor_tool_channel(4);
    let (codex, _) = open_scripted();
    let mut backend = Ledger::new(OmpBackend::new(&config, EditorToolHost::new(tx), codex));
    backend.new_session(dir.path(), None).unwrap();
    let session = loop {
        if let Some(Event::Session(SessionEvent::Created { session })) = backend.poll() {
            break session;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let prompt = |backend: &mut Ledger<OmpBackend>, text: &str| {
        let id = TurnId::mint();
        backend
            .prompt(
                &session,
                id,
                Prompt {
                    text: text.into(),
                    context: None,
                    recap: None,
                    images: Vec::new(),
                },
            )
            .unwrap();
        id
    };
    let _id = prompt(
        &mut backend,
        "Use the write tool to create approval-probe.txt containing no. Do nothing else.",
    );
    let call = timeout(Duration::from_secs(90), tools.recv())
        .await
        .expect("omp did not ask before the native write")
        .unwrap();
    assert!(matches!(
        call.request.call,
        EditorToolCall::ApproveNative { .. }
    ));
    assert!(!probe.exists(), "native write ran before approval");
    call.response.send(Ok(json!({"approved": false}))).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        if matches!(
            backend.poll(),
            Some(Event::Turn(crate::agent_backend::events::TurnEvent {
                kind: TurnEventKind::End(_),
                ..
            }))
        ) {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!probe.exists(), "denied native write still ran");

    let id = prompt(
        &mut backend,
        "Use the write tool to create approval-probe.txt containing no. Do nothing else.",
    );
    let call = timeout(Duration::from_secs(90), tools.recv())
        .await
        .expect("omp did not ask before the second native write")
        .unwrap();
    assert!(!probe.exists());
    backend.stop(&session, id).unwrap();
    call.response.send(Ok(json!({"approved": false}))).unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!probe.exists(), "stopped native write still ran");
}
