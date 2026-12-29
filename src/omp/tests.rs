use super::*;
use crate::{
    agent_backend::{
        events::{Completion, QueryKind, ReplyBody, TurnEnd},
        ids::QueryId,
        ledger::Ledger,
        testing::{assert_turn_discipline, open_scripted},
        types::{ModelResult, ModelSelection},
    },
    agent_tools::{editor_tool_channel, EditorToolCall, PendingEditorTool},
};
use serde_json::json;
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
    let first = rig.dir.path().join("one.png");
    let second = rig.dir.path().join("two.png");
    std::fs::write(&first, vec![1; 4 * 1024 * 1024]).unwrap();
    std::fs::write(&second, vec![2; 4 * 1024 * 1024]).unwrap();
    let id = TurnId::mint();
    rig.backend
        .prompt(
            &session,
            id,
            Prompt {
                text: "look".into(),
                context: None,
                recap: None,
                images: vec![first, second],
            },
        )
        .unwrap();
    let TurnEnd::Failed(failure) = rig.end(id).await else {
        panic!("oversized images must fail the turn")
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
    let event = old.next().await;
    assert!(
        matches!(event, Event::Session(SessionEvent::CreateFailed { .. })),
        "{event:?}"
    );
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
