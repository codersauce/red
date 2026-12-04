use super::*;
use crate::{
    agent_backend::{
        events::{Completion, Delivery, FailureCause, TurnEnd},
        ledger::Ledger,
        testing::{assert_turn_discipline, open_scripted},
    },
    agent_tools::{editor_tool_channel, EditorToolCall, PendingEditorTool},
};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

struct Rig {
    dir: tempfile::TempDir,
    backend: Ledger<ClaudeBackend>,
    tools: mpsc::Receiver<PendingEditorTool>,
    trace: Vec<Event>,
    auxiliary: crate::agent_backend::testing::Script,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("claude");
        fs::write(&script, include_str!("tests/cli.py")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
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
        fs::write(user.join("settings.json"),json!({
            "env":{"ANTHROPIC_API_KEY":"fixture-api-key"}, "hooks":{"SessionStart":["do not run"]}
        }).to_string()).unwrap();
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
async fn claude_refuses_native_tools_and_isolates_a_lost_session() {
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
