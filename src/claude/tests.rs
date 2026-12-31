use super::*;
use crate::{
    agent_backend::{
        events::{Completion, Delivery, FailureCause, TurnEnd},
        ledger::Ledger,
        testing::{assert_turn_discipline, open_scripted},
        types::Activity,
    },
    agent_tools::{editor_tool_channel, terminal_gate, EditorToolCall, PendingEditorTool},
};
use serde_json::{json, Value};
use std::{fs, time::Duration};

struct Rig {
    dir: tempfile::TempDir,
    backend: Ledger<ClaudeBackend>,
    tools: mpsc::Receiver<PendingEditorTool>,
    trace: Vec<Event>,
    auxiliary: crate::agent_backend::testing::Script,
}

impl Rig {
    fn new() -> Self {
        Self::configured(true)
    }

    fn configured(trusted: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("claude");
        crate::test_program::write_program(&script, include_str!("tests/cli.py"));
        let config = AgentConfig {
            backend: BackendKind::Claude,

            claude_command: Some(script.to_string_lossy().into()),
            ..Default::default()
        };
        let (tx, tools) = editor_tool_channel(4);
        let (codex, auxiliary) = open_scripted();
        let mut backend = ClaudeBackend::new(&config, EditorToolHost::new(tx), codex);
        backend.launch.locks = dir.path().join("locks");
        let user = dir.path().join("settings");
        fs::create_dir(&user).unwrap();
        if trusted {
            fs::write(user.join(".claude.json"),json!({"projects":{(dir.path().canonicalize().unwrap().to_str().unwrap()):{"hasTrustDialogAccepted":true}}}).to_string()).unwrap();
        }
        backend.launch.config_dir = Some(user);
        Self {
            dir,
            backend: Ledger::new(backend),
            tools,
            trace: Vec::new(),
            auxiliary,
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
        .expect("mock Claude Code did not respond");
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
            .unwrap()
            .unwrap()
    }

    async fn end(&mut self, id: TurnId) -> TurnEnd {
        loop {
            if let Event::Turn(TurnEvent {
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
async fn claude_uses_the_live_turn_and_matches_the_tool_arguments() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "write");
    let call = rig.tool().await;
    assert_eq!(call.request.session_id, session);
    assert_eq!(call.request.turn, Some(id));
    assert!(
        matches!(call.request.call,EditorToolCall::WriteFile{expected_revision:2,ref content,..} if content=="edit")
    );
    call.response.send(Ok(json!({"saved":false}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));

    let id = rig.prompt(&session, "mismatch");
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    assert!(rig.tools.try_recv().is_err());
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn claude_closes_cancelled_queued_turns_without_a_result_and_handles_racing_failures() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "queued");
    rig.backend.stop(&session, id).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Stopped);
    for prompt in ["stop", "failure", "api-error", "normal"] {
        let id = rig.prompt(&session, prompt);
        assert!(matches!(
            rig.next().await,
            Event::Turn(TurnEvent {
                kind: TurnEventKind::Accepted,
                ..
            })
        ));
        if matches!(prompt, "stop" | "failure") {
            rig.backend.stop(&session, id).unwrap();
        }
        let end = rig.end(id).await;
        match prompt {
            "stop" => assert_eq!(end, TurnEnd::Stopped),
            "normal" => assert_eq!(end, TurnEnd::Completed(Completion::EndTurn)),
            _ => assert!(
                matches!(end,TurnEnd::Failed(f) if f.delivery==Delivery::Accepted && f.message.contains("api_error"))
            ),
        }
    }
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn rejecting_a_stop_does_not_revive_old_approvals() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let id = rig.prompt(&session, "rejected");
    let first = rig.tool().await;
    rig.backend.stop(&session, id).unwrap();
    while !matches!(
        rig.next().await,
        Event::Turn(TurnEvent {
            kind: TurnEventKind::StopFailed { .. },
            ..
        })
    ) {}
    assert!(first.response.is_expired());
    drop(first);
    let next = rig.tool().await;
    assert!(!next.response.is_expired());
    next.response.send(Ok(json!({"saved":true}))).unwrap();
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn claude_refuses_disconnected_editor_and_isolates_a_lost_session() {
    let mut rig = Rig::new();
    let a = rig.open().await;
    let b = rig.open().await;
    let id = rig.prompt(&a, "unsafe");
    assert!(matches!(rig.end(id).await,TurnEnd::Failed(f) if f.cause==FailureCause::BackendLost));
    assert!(matches!(rig.next().await, Event::Lost(l) if l.scope==LostScope::Session(a)));
    assert!(rig.tools.try_recv().is_err());
    let id = rig.prompt(&b, "normal");
    assert_eq!(rig.end(id).await, TurnEnd::Completed(Completion::EndTurn));
    let id = rig.prompt(&b, "crash");
    assert!(matches!(rig.end(id).await,TurnEnd::Failed(f) if f.delivery==Delivery::Accepted));
    assert!(matches!(rig.next().await,Event::Lost(l) if l.scope==LostScope::Session(b)));
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn claude_reports_its_catalog_and_confirms_effort() {
    let mut rig = Rig::new();
    rig.backend.ensure(rig.dir.path()).unwrap();
    rig.backend.list_models(QueryId(1)).unwrap();
    assert!(
        matches!(rig.next().await, Event::Reply{result:Ok(ReplyBody::Model(ModelResult::Catalog(v))),..}
        if v[0].supported_reasoning_efforts.as_ref().unwrap().len()==2)
    );
    let session = rig.open().await;
    rig.backend
        .set_model(
            QueryId(2),
            &session,
            ModelSelection {
                model: "next".into(),
                effort: Some("high".into()),
            },
        )
        .unwrap();
    assert!(
        matches!(rig.next().await,Event::Session(SessionEvent::ModelChanged{model,..})
        if model.model=="next"&&model.effort.as_deref()==Some("high"))
    );
    assert!(matches!(
        rig.next().await,
        Event::Reply {
            id: QueryId(2),
            result: Ok(_),
            ..
        }
    ));
}

#[tokio::test]
async fn auxiliary_codex_loss_finishes_its_requests_without_ending_claude() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let turn = rig.prompt(&session, "hold");
    let write = rig.tool().await;
    rig.backend
        .inline_assist()
        .unwrap()
        .start(
            "inline".into(),
            rig.dir.path(),
            "Question".into(),
            String::new(),
        )
        .unwrap();
    rig.backend
        .commit_messages()
        .unwrap()
        .generate(QueryId(2), rig.dir.path(), "Diff".into())
        .unwrap();
    rig.auxiliary.lose("Codex exited");
    assert!(matches!(
        rig.next().await,
        Event::Reply {
            id: QueryId(2),
            result: Err(_),
            ..
        }
    ));
    assert!(
        matches!(rig.next().await, Event::Inline(InlineEvent::Failed {request:Some(id),..}) if id=="inline")
    );
    assert!(!write.response.is_expired());
    write.response.send(Ok(json!({"saved":true}))).unwrap();
    assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
}

#[tokio::test]
async fn claude_rejects_a_foreign_session_and_releases_the_process_on_close() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let saved = SavedSession {
        session: session.clone(),
        backend: BackendKind::Codex,
        model: None,
        contract: Some(rig.backend.contract()),
    };
    assert_eq!(rig.backend.continuity(&saved), Continuity::Foreign);
    assert!(rig.backend.restore(rig.dir.path(), &saved).is_err());
    let id = rig.prompt(&session, "hold");
    let mut write = rig.tool().await;
    assert!(!write.response.is_expired());
    rig.backend.close(&session).unwrap();
    assert!(
        matches!(rig.next().await, Event::Turn(t) if t.turn==id && t.kind==TurnEventKind::StopRequested)
    );
    timeout(Duration::from_secs(5), write.response.closed())
        .await
        .unwrap();
    assert!(write.response.is_expired());
    assert!(!rig.backend.is_connected(&session));
}

#[tokio::test]
async fn claude_bash_requires_an_exact_one_shot_decision_and_reports_results() {
    use crate::agent_backend::types::{Activity, ToolStatus};
    let mut rig = Rig::new();
    let session = rig.open().await;
    for prompt in [
        "bash",
        "bash-error",
        "bash-denied",
        "bash-mismatch",
        "bash-background",
        "bash-override",
    ] {
        let turn = rig.prompt(&session, prompt);
        if prompt != "bash-mismatch" {
            let call = rig.tool().await;
            assert_eq!(call.request.session_id, session);
            assert_eq!(call.request.turn, Some(turn));
            assert!(
                matches!(call.request.call, EditorToolCall::ApproveNative { message, .. } if message.contains("cargo test"))
            );
            call.response
                .send(Ok(
                    json!({"approved": matches!(prompt,"bash"|"bash-error")}),
                ))
                .unwrap();
        }
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
        assert!(rig.tools.try_recv().is_err());
        assert!(rig.trace.iter().any(|event| matches!(event,
            Event::Turn(TurnEvent { turn: t, kind: TurnEventKind::Activity(Activity::ToolFinished(tool)), .. })
            if *t == turn && tool.tool_call_id == "cmd" && match prompt {
                "bash" => tool.status == ToolStatus::Completed && tool.detail == "passed",
                "bash-error" => tool.status == ToolStatus::Failed && tool.detail == "Exit code 7",
                "bash-denied" | "bash-background" | "bash-override" => tool.status == ToolStatus::Cancelled,
                _ => tool.status == ToolStatus::Failed,
            })));
    }
    assert_turn_discipline(&rig.trace);
}

#[tokio::test]
async fn stopping_claude_bash_expires_the_dialog_without_blocking_another_session() {
    let mut rig = Rig::new();
    let first = rig.open().await;
    let other = rig.open().await;
    let turn = rig.prompt(&first, "bash");
    let question = rig.tool().await;
    let second = rig.prompt(&other, "normal");
    assert_eq!(
        rig.end(second).await,
        TurnEnd::Completed(Completion::EndTurn)
    );
    rig.backend.stop(&first, turn).unwrap();
    assert_eq!(rig.end(turn).await, TurnEnd::Stopped);
    assert!(question.response.is_expired());
}

#[tokio::test]
async fn claude_provider_runs_automatic_commands_and_ask_mode_requests_a_decision() {
    use crate::agent_backend::types::{Activity, ToolStatus};
    let mut rig = Rig::new();
    let session = rig.open().await;
    let turn = rig.prompt(&session, "policy-denial");
    assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    assert!(rig.tools.try_recv().is_err());
    assert!(rig.trace.iter().any(|event| matches!(event,
        Event::Turn(TurnEvent { kind: TurnEventKind::Activity(Activity::ToolFinished(tool)), .. })
        if tool.status == ToolStatus::Failed && tool.detail == "Permission denied")));

    let turn = rig.prompt(&session, "automatic");
    assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    assert!(rig.tools.try_recv().is_err());
    assert!(rig.trace.iter().any(|event| matches!(event,
        Event::Turn(TurnEvent { kind: TurnEventKind::Activity(Activity::ToolFinished(tool)), .. })
        if tool.status == ToolStatus::Completed && tool.detail == "/workspace")));

    let mut rig = Rig::new();
    let session = rig.open().await;
    let turn = rig.prompt(&session, "bash-always");
    let call = rig.tool().await;
    assert!(matches!(
        call.request.call,
        EditorToolCall::ApproveNative { .. }
    ));
    call.response.send(Ok(json!({"approved":true}))).unwrap();
    assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
}

#[tokio::test]
async fn model_discovery_cannot_authorize_a_native_claude_start_or_resume() {
    let mut rig = Rig::configured(false);
    let cwd = rig.dir.path();
    rig.backend.ensure(cwd).unwrap();
    let saved = SavedSession {
        backend: BackendKind::Claude,
        session: SessionId::from_raw(Uuid::new_v4().to_string()),
        model: None,
        contract: Some(rig.backend.contract()),
    };
    assert!(rig.backend.new_session(cwd, None).is_err());
    assert!(rig.backend.restore(cwd, &saved).is_err());
}

#[tokio::test]
async fn claude_starts_in_a_worktree_of_a_trusted_repository() {
    let mut rig = Rig::configured(false);
    let root = rig.dir.path().canonicalize().unwrap();
    let (main, worktree) = (root.join("main"), root.join("worktree"));
    fs::create_dir(&main).unwrap();
    for args in [
        &["init", "-q"][..],
        &["commit", "-q", "--allow-empty", "-m", "a"],
        &["worktree", "add", "-q", "../worktree"],
    ] {
        let git = std::process::Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&main)
            .output()
            .unwrap();
        assert!(git.status.success(), "{args:?}");
    }
    assert!(rig.backend.new_session(&worktree, None).is_err());

    let trust =
        json!({ "projects": { main.to_str().unwrap(): { "hasTrustDialogAccepted": true } } });
    fs::write(root.join("settings/.claude.json"), trust.to_string()).unwrap();
    rig.backend.new_session(&worktree, None).unwrap();
    let event = rig.next().await;
    assert!(
        matches!(event, Event::Session(SessionEvent::Created { .. })),
        "{event:?}"
    );
}

#[tokio::test]
async fn claude_retires_reused_approval_ids_and_accepts_claude_bypass_mode() {
    let mut rig = Rig::new();
    let session = rig.open().await;
    let turn = rig.prompt(&session, "bash-reused");
    assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    while let Ok(call) = rig.tools.try_recv() {
        assert!(call.response.is_expired());
    }
    let turn = rig.prompt(&session, "bypass");
    assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
}

/// Answers the question for the user's terminals.
async fn list_shell(rig: &mut Rig, shell: Value) {
    let call = rig.tool().await;
    assert!(matches!(
        call.request.call,
        EditorToolCall::ListTerminals {}
    ));
    let list = json!({"the_users": [{"terminal": "@shell", "folder": "/work", "shell": shell}]});
    call.response.send(Ok(list)).unwrap();
}

#[tokio::test]
async fn a_line_is_checked_as_the_users_shell_reads_it() {
    if !terminal_gate::AVAILABLE {
        return;
    }
    let mut rig = Rig::new();
    let path = rig.dir.path().join("rules.json");
    let deny = json!({"permissions": {"deny": ["Bash(denied *)"]}});
    let session = rig.open().await;
    const UNSURE: &[&str] = &["how your shell reads"];
    const SUDO: &[&str] = &["how your shell reads", "as another user"];
    // The rules, the shell, the line, and what the question says. `None` is a refusal.
    for (rules, shell, line, question) in [
        (json!({}), json!("fish"), r"s\x75do a", Some(SUDO)),
        (json!({}), json!("fish"), r"ok \x75", Some(UNSURE)),
        (json!({}), json!("fish"), "ok a", Some(&[][..])),
        (
            json!({}),
            json!("bash"),
            r"s\udo a",
            Some(&["as another user"][..]),
        ),
        (json!({}), json!("zsh"), "ok a # b", Some(UNSURE)),
        (json!({}), json!("bash"), "ok a # b", Some(&[][..])),
        (json!({}), json!("tcsh"), "ok a", Some(UNSURE)),
        (json!({}), json!(null), "ok a", Some(UNSURE)),
        (deny.clone(), json!("fish"), r"d\x65nied denied", None),
        (deny.clone(), json!("zsh"), "ok # ; denied a", None),
        (deny.clone(), json!("bash"), r"$'d\x65nied' denied", None),
        (deny.clone(), json!("tcsh"), "denied a", None),
        (deny, json!("fish"), "ok a", Some(&[][..])),
    ] {
        fs::write(&path, rules.to_string()).unwrap();
        let turn = rig.prompt(&session, &format!("terminal @shell {line}"));
        list_shell(&mut rig, shell.clone()).await;
        let Some(question) = question else {
            assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
            assert!(rig.tools.try_recv().is_err(), "{shell}: {line}");
            continue;
        };
        let mut call = rig.tool().await;
        if !question.is_empty() {
            let EditorToolCall::ApproveNative { message, .. } = &call.request.call else {
                panic!("{shell}: {line}: {:?}", call.request.call);
            };
            for part in question {
                assert!(message.contains(part), "{line}: {message}");
            }
            call.response.send(Ok(json!({"approved": true}))).unwrap();
            call = rig.tool().await;
        }
        let EditorToolCall::RunInTerminal { read_for, .. } = &call.request.call else {
            panic!("{shell}: {line}: {:?}", call.request.call);
        };
        assert_eq!(read_for.as_deref(), shell.as_str());
        let result = json!({"ok": true, "status": "exited", "exit_code": 0});
        call.response.send(Ok(result)).unwrap();
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    }
}

#[tokio::test]
async fn claude_terminal_commands_ask_once_for_each_exact_command() {
    if !terminal_gate::AVAILABLE {
        return;
    }
    let mut rig = Rig::new();
    let session = rig.open().await;
    // The prompt is the command. Claude's own question about the tool stays silent.
    for (prompt, asks, approve) in [
        ("terminal cargo test", true, false),
        ("terminal cargo test", true, true),
        ("terminal cargo test", false, true),
        ("terminal cargo test --all", true, true),
    ] {
        let turn = rig.prompt(&session, prompt);
        let mut call = rig.tool().await;
        if asks {
            let EditorToolCall::ApproveNative {
                message,
                command,
                lasting,
            } = &call.request.call
            else {
                panic!("{:?}", call.request.call);
            };
            assert!(*lasting);
            assert_eq!(command.as_deref(), prompt.strip_prefix("terminal "));
            for part in ["without a sandbox", "will not ask again"] {
                assert!(message.contains(part), "{message}");
            }
            call.response
                .send(Ok(json!({"approved": approve})))
                .unwrap();
            if !approve {
                assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
                assert!(rig.tools.try_recv().is_err());
                continue;
            }
            call = rig.tool().await;
        }
        assert!(matches!(
            &call.request.call,
            EditorToolCall::RunInTerminal { command, .. } if prompt.ends_with(command)
        ));
        let result = json!({"ok": true, "status": "exited", "exit_code": 1});
        call.response.send(Ok(result)).unwrap();
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    }
    // Another conversation starts without any of it.
    let other = rig.open().await;
    rig.prompt(&other, "terminal cargo test");
    let call = rig.tool().await;
    assert!(matches!(
        call.request.call,
        EditorToolCall::ApproveNative { .. }
    ));
    let command = crate::agent_backend::types::TerminalCommand {
        command: "ls".into(),
        directory: rig.dir.path().into(),
        cols: 80,
        rows: 24,
    };
    assert!(matches!(
        rig.backend.run_in_terminal(&other, command.clone()),
        Ok(AgentProgram::RunByRed)
    ));
    rig.backend.close(&other).unwrap();
    assert!(rig.backend.run_in_terminal(&other, command).is_err());
}

#[tokio::test]
async fn claude_bash_rules_hold_in_every_terminal() {
    if !terminal_gate::AVAILABLE {
        return;
    }
    let mut rig = Rig::new();
    let path = rig.dir.path().join("rules.json");
    let set = |rules: Value| fs::write(&path, rules.to_string()).unwrap();
    set(json!({"permissions": {"deny": ["Bash(denied *)"], "ask": ["Bash(asked *)"]}}));
    let session = rig.open().await;

    for prompt in ["terminal denied a", "terminal @shell ok && denied a"] {
        let turn = rig.prompt(&session, prompt);
        if prompt.contains('@') {
            list_shell(&mut rig, json!("bash")).await;
        }
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
        assert!(rig.tools.try_recv().is_err(), "{prompt}");
        let reason = rig.trace.iter().rev().find_map(|event| match event {
            Event::Turn(TurnEvent {
                kind: TurnEventKind::Activity(Activity::ToolFinished(tool)),
                ..
            }) => Some(tool.detail.clone()),
            _ => None,
        });
        assert!(reason
            .unwrap()
            .contains("rule `Bash(denied *)` denies this"));
    }

    const ASKS: Option<&str> = Some("Your Claude Code rule `Bash(asked *)` asks before this.");
    const DOUBT: Option<&str> =
        Some("Red could not check this against your Claude Code rules. It runs");
    // An answer in a form that Red doesn't know.
    let broken = json!({"permissions": {"deny": "Bash"}});
    // The rules from here on, the prompt, what the question says, and whether a yes lasts.
    for (rules, prompt, question, lasting) in [
        (None, "terminal asked a", ASKS, false),
        (None, "terminal asked a", ASKS, false),
        (None, "terminal @shell asked a", ASKS, false),
        (None, "terminal @shell ok a", None, false),
        (
            None,
            "terminal ok a",
            Some("a terminal you can watch"),
            true,
        ),
        (None, "terminal ok a", None, false),
        (Some(broken), "terminal @shell ok a", DOUBT, false),
        (None, "terminal @shell ok a", DOUBT, false),
        (None, "terminal ok a", DOUBT, true),
        (None, "terminal ok a", None, false),
        (Some(json!({})), "terminal @shell asked a", None, false),
    ] {
        if let Some(rules) = rules {
            set(rules);
        }
        let turn = rig.prompt(&session, prompt);
        if prompt.contains('@') {
            list_shell(&mut rig, json!("bash")).await;
        }
        let mut call = rig.tool().await;
        if let Some(question) = question {
            let EditorToolCall::ApproveNative {
                message,
                lasting: lasts,
                ..
            } = &call.request.call
            else {
                panic!("{prompt}: {:?}", call.request.call);
            };
            assert!(message.contains(question), "{prompt}: {message}");
            assert_eq!(*lasts, lasting, "{prompt}");
            call.response.send(Ok(json!({"approved": true}))).unwrap();
            call = rig.tool().await;
        }
        assert!(
            matches!(call.request.call, EditorToolCall::RunInTerminal { .. }),
            "{prompt}: {:?}",
            call.request.call
        );
        let result = json!({"ok": true, "status": "exited", "exit_code": 0});
        call.response.send(Ok(result)).unwrap();
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    }
}

#[tokio::test]
async fn a_rule_about_files_counts_in_the_folder_of_the_users_terminal() {
    if !terminal_gate::AVAILABLE {
        return;
    }
    let mut rig = Rig::new();
    let rules = json!({"permissions": {"deny": ["Read(~/secrets/**)"]}});
    fs::write(rig.dir.path().join("rules.json"), rules.to_string()).unwrap();
    let session = rig.open().await;
    for (folder, asks) in [
        (json!("~/secrets"), true),
        (json!("/work"), false),
        (json!(null), true),
    ] {
        let turn = rig.prompt(&session, "terminal @shell cat key");
        let call = rig.tool().await;
        assert!(matches!(
            call.request.call,
            EditorToolCall::ListTerminals {}
        ));
        let list = json!({"the_users": [{"terminal": "@shell", "folder": folder, "shell": "sh"}]});
        call.response.send(Ok(list)).unwrap();
        let mut call = rig.tool().await;
        if asks {
            let EditorToolCall::ApproveNative { message, .. } = &call.request.call else {
                panic!("{folder}: {:?}", call.request.call);
            };
            assert!(message.contains("could not check this"), "{message}");
            call.response.send(Ok(json!({"approved": true}))).unwrap();
            call = rig.tool().await;
        }
        assert!(
            matches!(call.request.call, EditorToolCall::RunInTerminal { .. }),
            "{folder}: {:?}",
            call.request.call
        );
        let result = json!({"ok": true, "status": "exited", "exit_code": 0});
        call.response.send(Ok(result)).unwrap();
        assert_eq!(rig.end(turn).await, TurnEnd::Completed(Completion::EndTurn));
    }
}
