//! The small model session behind the layer.
//!
//! It is separate from the agent window: its own process, no tools, no project
//! settings, nothing saved. It starts when the layer first opens, so it is usually
//! ready before the user has finished typing, and it stays for the next request.
//!
//! The model only has to stream text, because the steps are lines of that text (see
//! [`super::script`]). That is why Codex and Claude Code need so little here.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
};

use crate::{
    agent_backend::ids::BackendKind,
    claude::launch::MINIMUM_VERSION,
    codex::{self, SETUP_TIMEOUT},
    config::AgentConfig,
    ui::guide::NAME,
    utils,
};

/// A turn without a word for this long is given up.
const SILENCE: Duration = Duration::from_secs(40);
/// Stopping is quick. A session that cannot do it is replaced.
const STOPPING: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    /// The session is up and answers with this model.
    Ready(String),
    Text {
        turn: u64,
        text: String,
    },
    Done {
        turn: u64,
    },
    /// The session is over. The next request starts a new one.
    Lost(String),
}

#[derive(Debug)]
pub(crate) enum Say {
    Ask {
        turn: u64,
        text: String,
    },
    /// Stop the running turn. Late text for it is ignored by its number.
    Stop,
}

/// The editor's end. Dropping it ends the process.
pub(crate) struct Voice {
    say: mpsc::UnboundedSender<Say>,
    heard: mpsc::UnboundedReceiver<Heard>,
}

/// The other end, driven by a provider or by a test.
pub(crate) struct Speaker {
    pub say: mpsc::UnboundedReceiver<Say>,
    pub heard: mpsc::UnboundedSender<Heard>,
}

/// Which program and model to use.
#[derive(Debug, Clone)]
pub(crate) struct Choice {
    kind: BackendKind,
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

impl Choice {
    /// Uses the agent the user configured, with a small model.
    pub fn new(config: &AgentConfig) -> Self {
        let kind = config.backend;
        let (command, args, env) = match kind {
            BackendKind::Claude => (config.claude_command.clone(), vec![], vec![]),
            BackendKind::Codex => (
                config.command.clone(),
                config.args.clone(),
                config.env.clone().into_iter().collect(),
            ),
        };
        Self {
            kind,
            command: command.unwrap_or_else(|| {
                match kind {
                    BackendKind::Claude => "claude",
                    BackendKind::Codex => "codex",
                }
                .to_string()
            }),
            args,
            env,
        }
    }
}

impl Voice {
    pub fn pair() -> (Self, Speaker) {
        let (say, say_end) = mpsc::unbounded_channel();
        let (heard_end, heard) = mpsc::unbounded_channel();
        (
            Self { say, heard },
            Speaker {
                say: say_end,
                heard: heard_end,
            },
        )
    }

    pub fn start(choice: Choice, briefing: String) -> Self {
        let (voice, mut speaker) = Self::pair();
        tokio::spawn(async move {
            let result = match choice.kind {
                BackendKind::Claude => claude(&choice, &briefing, &mut speaker).await,
                BackendKind::Codex => codex(&choice, &briefing, &mut speaker).await,
            };
            if let Err(error) = result {
                let _ = speaker.heard.send(Heard::Lost(format!("{error:#}")));
            }
        });
        voice
    }

    pub fn say(&self, say: Say) -> bool {
        self.say.send(say).is_ok()
    }

    pub fn poll(&mut self) -> Option<Heard> {
        self.heard.try_recv().ok()
    }
}

struct Program {
    /// Kills the program when it is dropped.
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// Where it runs. Goes after the program.
    directory: TempDir,
}

fn spawn(
    choice: &Choice,
    configure: impl FnOnce(&mut Command, &Path) -> Result<()>,
) -> Result<Program> {
    let executable = utils::find_executable(&choice.command)
        .with_context(|| format!("{} was not found", choice.kind.name()))?;
    // It starts in another directory, where a relative path means something else.
    let executable = std::path::absolute(executable)?;
    // Not the project: its instructions and hooks have no say here. Private and new, so
    // nobody else on this computer can leave instructions in it either.
    let directory = tempfile::Builder::new()
        .prefix("red-flare-")
        .tempdir()
        .context("Cannot create a working directory")?;
    let mut command = Command::new(executable);
    command
        .current_dir(directory.path())
        .envs(choice.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    configure(&mut command, directory.path())?;
    let mut child = command
        .spawn()
        .with_context(|| format!("Cannot start {}", choice.kind.name()))?;
    Ok(Program {
        input: child.stdin.take().context("no stdin")?,
        output: BufReader::new(child.stdout.take().context("no stdout")?),
        _child: child,
        directory,
    })
}

async fn silence_after(patience: Option<Duration>) {
    match patience {
        Some(patience) => tokio::time::sleep(patience).await,
        None => std::future::pending().await,
    }
}

// Claude Code ------------------------------------------------------------------

/// A stopped question that Claude Code has not let go of yet.
struct Stopping {
    request: String,
    prompt: String,
}

async fn claude(choice: &Choice, briefing: &str, speaker: &mut Speaker) -> Result<()> {
    let model = "haiku";
    let mut program = spawn(choice, |command, directory| {
        // In a file, because Windows limits a command line and others can read it.
        let system_prompt = directory.join("briefing");
        std::fs::write(&system_prompt, briefing).context("Cannot write the briefing")?;
        command
            .env("CLAUDE_CODE_ENTRYPOINT", "red")
            // Thinking first would delay every visible reaction.
            .env("MAX_THINKING_TOKENS", "0")
            .args(["-p", "--verbose"])
            .args(["--input-format", "stream-json"])
            .args(["--output-format", "stream-json"])
            .arg("--include-partial-messages")
            .args(["--restricted", "--strict-mcp-config", "--tools", ""])
            .args(["--disable-slash-commands", "--no-session-persistence"])
            .args(["--model", model])
            .arg("--system-prompt-file")
            .arg(system_prompt);
        Ok(())
    })?;
    send(
        &mut program.input,
        &json!({"type":"control_request","request_id":"red-start","request":{"subtype":"initialize"}}),
    )
    .await?;
    let mut lines = lines(program.output);
    // Red's number for the running turn, and the name Claude Code knows its prompt by.
    let mut turn: Option<(u64, String)> = None;
    let mut stopping: Option<Stopping> = None;
    let mut waiting: Option<Say> = None;
    loop {
        // One question at a time, so that every answer has only one it can belong to.
        if turn.is_none() && stopping.is_none() {
            if let Some(Say::Ask { turn: next, text }) = waiting.take() {
                let prompt = uuid::Uuid::new_v4().to_string();
                send(&mut program.input, &json!({
                    "type": "user", "session_id": "", "parent_tool_use_id": null, "uuid": prompt,
                    "message": {"role": "user", "content": text},
                })).await?;
                turn = Some((next, prompt));
            }
        }
        let patience = match (&turn, &stopping) {
            (_, Some(_)) => Some(STOPPING),
            (Some(_), None) => Some(SILENCE),
            (None, None) => None,
        };
        tokio::select! {
            say = speaker.say.recv() => match say {
                None => return Ok(()),
                Some(ask @ Say::Ask { .. }) => waiting = Some(ask),
                Some(Say::Stop) => {
                    waiting = None;
                    if let Some((_, prompt)) = turn.take() {
                        let request = uuid::Uuid::new_v4().to_string();
                        send(&mut program.input, &json!({
                            "type": "control_request", "request_id": request,
                            "request": {"subtype": "interrupt", "cancel_queued": true},
                        })).await?;
                        stopping = Some(Stopping { request, prompt });
                    }
                }
            },
            frame = lines.recv() => {
                let frame = frame.with_context(|| format!(
                    "Claude Code stopped. It has to be {MINIMUM_VERSION} or newer and signed in \
                     (`claude auth status`)."
                ))?;
                match frame["type"].as_str().unwrap_or_default() {
                    "control_response" => {
                        let reply = &frame["response"];
                        let id = reply["request_id"].as_str().unwrap_or_default();
                        if id == "red-start" {
                            let _ = speaker.heard.send(Heard::Ready(model.to_string()));
                        }
                        // A prompt that was still in the queue ends without a result.
                        stopping.take_if(|stop| {
                            stop.request == id
                                && reply["response"]["cancelled"]
                                    .as_array()
                                    .is_some_and(|gone| gone.iter().any(|id| *id == stop.prompt))
                        });
                    }
                    "system" if frame["subtype"] == "init" => {
                        if let Some(model) = frame["model"].as_str() {
                            let _ = speaker.heard.send(Heard::Ready(model.to_string()));
                        }
                    }
                    "stream_event" => {
                        let delta = &frame["event"]["delta"];
                        if let (Some((turn, _)), "text_delta", Some(text)) =
                            (&turn, delta["type"].as_str().unwrap_or_default(), delta["text"].as_str())
                        {
                            let _ = speaker.heard.send(Heard::Text { turn: *turn, text: text.to_string() });
                        }
                    }
                    // The end of the stopped turn, or else of the running one.
                    "result" if stopping.take().is_none() => {
                        if let Some((turn, _)) = turn.take() {
                            ensure!(
                                frame["is_error"] != true,
                                "{}", frame["result"].as_str().unwrap_or("Claude Code could not answer")
                            );
                            let _ = speaker.heard.send(Heard::Done { turn });
                        }
                    }
                    _ => {}
                }
            }
            () = silence_after(patience) => bail!("Claude Code did not answer"),
        }
    }
}

// Codex ------------------------------------------------------------------------

/// Small, quick models first. The catalog decides which of them exist.
const SMALL_CODEX_MODELS: &[&str] = &["spark", "nano", "mini", "luna", "flash"];

async fn codex(choice: &Choice, briefing: &str, speaker: &mut Speaker) -> Result<()> {
    let mut program = spawn(choice, |command, _| {
        command.arg("app-server").arg("--stdio").args(&choice.args);
        for feature in [
            "apps",
            "connectors",
            "plugins",
            "remote_plugin",
            "skill_mcp_dependency_install",
        ] {
            command.args(["-c", &format!("features.{feature}=false")]);
        }
        Ok(())
    })?;
    let input = &mut program.input;
    let output = &mut program.output;
    let cwd = program.directory.path();
    let setup = tokio::time::timeout(SETUP_TIMEOUT, async {
        codex::request(input, output, json!({
            "id": "red-initialize", "method": "initialize",
            "params": {
                "clientInfo": {"name": "red", "title": "Red Editor", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true},
            },
        }), "red-initialize").await?;
        codex::write_message(input, &json!({"method": "initialized", "params": {}})).await?;
        let config = codex::request(
            input,
            output,
            json!({
                "id": "red-config", "method": "config/read",
                "params": {"includeLayers": false, "cwd": cwd},
            }),
            "red-config",
        )
        .await?;
        let mut config = codex::restricted_config(&config, &Default::default())
            .context("Codex could not restrict configured tools")?;
        let requirements = codex::request(
            input,
            output,
            json!({"id": "red-requirements", "method": "configRequirements/read"}),
            "red-requirements",
        )
        .await?;
        ensure!(
            codex::required_hooks_mode(&requirements, &Default::default()) == Some(false),
            "Your organization's Codex rules require hooks or extensions, which {NAME} runs without"
        );
        let models = codex::request(
            input,
            output,
            json!({
                "id": "red-models", "method": "model/list",
                "params": {"limit": 100, "cursor": null, "includeHidden": false},
            }),
            "red-models",
        )
        .await?;
        let models = models
            .pointer("/result/data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (model, effort) = codex_model(&models);
        crate::log!(
            "guide: codex offers {:?}, using {model:?} with effort {effort:?}",
            models
                .iter()
                .filter_map(|model| model["model"].as_str())
                .collect::<Vec<_>>()
        );
        if let Some(effort) = &effort {
            config["model_reasoning_effort"] = json!(effort);
        }
        let mut params = json!({
            "cwd": cwd, "ephemeral": true, "approvalPolicy": "never", "sandbox": "read-only",
            "environments": [], "dynamicTools": [], "config": config,
            "baseInstructions": briefing, "serviceName": "red-guide",
        });
        if let Some(model) = &model {
            params["model"] = json!(model);
        }
        let thread = codex::request(
            input,
            output,
            json!({"id": "red-thread", "method": "thread/start", "params": params}),
            "red-thread",
        )
        .await?;
        let id = thread
            .pointer("/result/thread/id")
            .and_then(Value::as_str)
            .context("Codex did not open a conversation")?
            .to_string();
        let model = thread
            .pointer("/result/model")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(model)
            .unwrap_or_default();
        Ok::<_, anyhow::Error>((
            id,
            match effort {
                Some(effort) => format!("{model} ({effort})"),
                None => model,
            },
        ))
    });
    let (thread, model) = setup.await.context("Codex did not start in time")??;
    let _ = speaker.heard.send(Heard::Ready(model));

    let mut lines = lines(program.output);
    // Red's number for the running turn, and Codex's id once it is known.
    let mut turn: Option<(u64, Option<String>)> = None;
    // Codex may write its answer twice, first as a note and then as the final
    // message. Following both would run every command twice, so the first counts.
    let mut answer: Option<String> = None;
    let mut answered = false;
    let mut next_id = 0_u64;
    let mut waiting: Option<Say> = None;
    // A turn can be stopped before Codex has said what it is called.
    let mut stop_when_named = false;
    loop {
        // Codex runs one turn per thread, so a new question waits for the old turn.
        if turn.is_none() {
            if let Some(Say::Ask { turn: next, text }) = waiting.take() {
                next_id += 1;
                turn = Some((next, None));
                (answer, answered, stop_when_named) = (None, false, false);
                codex::write_message(
                    &mut program.input,
                    &json!({
                        "id": format!("red-turn-{next_id}"), "method": "turn/start",
                        "params": {
                            "threadId": thread, "input": [{"type": "text", "text": text}],
                            "approvalPolicy": "never", "sandboxPolicy": {"type": "readOnly"},
                            "environments": [],
                        },
                    }),
                )
                .await?;
            }
        }
        tokio::select! {
            say = speaker.say.recv() => match say {
                None => return Ok(()),
                Some(ask @ Say::Ask { .. }) => waiting = Some(ask),
                Some(Say::Stop) => {
                    waiting = None;
                    match &turn {
                        Some((_, Some(id))) => {
                            next_id += 1;
                            stop_codex(&mut program.input, next_id, &thread, id).await?;
                        }
                        Some((_, None)) => stop_when_named = true,
                        None => {}
                    }
                }
            },
            frame = lines.recv() => {
                let frame = frame.context("Codex stopped. Check `codex login status`.")?;
                let params = &frame["params"];
                match frame["method"].as_str().unwrap_or_default() {
                    "turn/started" => {
                        if let Some((_, id)) = &mut turn {
                            *id = params["turn"]["id"].as_str().map(str::to_string);
                            if let (true, Some(id)) = (stop_when_named, id) {
                                next_id += 1;
                                stop_codex(&mut program.input, next_id, &thread, id).await?;
                            }
                        }
                    }
                    "item/agentMessage/delta" => {
                        let item = params["itemId"].as_str().unwrap_or_default();
                        let first = answer.get_or_insert_with(|| item.to_string()) == item;
                        if let (Some((turn, _)), Some(text), true) =
                            (&turn, params["delta"].as_str(), first && !answered)
                        {
                            let _ = speaker.heard.send(Heard::Text { turn: *turn, text: text.to_string() });
                        }
                    }
                    "item/completed" if !answered && params["item"]["type"] == "agentMessage" => {
                        if let Some((turn, id)) = &turn {
                            answered = true;
                            let _ = speaker.heard.send(Heard::Done { turn: *turn });
                            if let Some(id) = id {
                                next_id += 1;
                                stop_codex(&mut program.input, next_id, &thread, id).await?;
                            }
                        }
                    }
                    "turn/completed" => {
                        if let Some((turn, _)) = turn.take() {
                            ensure!(
                                answered || params["turn"]["status"] != "failed",
                                "{}", params["turn"]["error"]["message"].as_str().unwrap_or("Codex could not answer")
                            );
                            if !answered {
                                let _ = speaker.heard.send(Heard::Done { turn });
                            }
                        }
                    }
                    // A refused question, such as one for an unknown model. A refused stop
                    // only means that the turn had already ended.
                    "" if !frame["error"].is_null()
                        && turn.is_some()
                        && frame["id"].as_str().is_some_and(|id| id.starts_with("red-turn-")) =>
                    {
                        bail!("{}", frame["error"]["message"].as_str().unwrap_or("Codex refused the request"));
                    }
                    _ => {}
                }
            }
            () = silence_after(turn.is_some().then_some(SILENCE)) => bail!("Codex did not answer"),
        }
    }
}

async fn stop_codex(input: &mut ChildStdin, number: u64, thread: &str, turn: &str) -> Result<()> {
    let request = json!({
        "id": format!("red-stop-{number}"), "method": "turn/interrupt",
        "params": {"threadId": thread, "turnId": turn},
    });
    codex::write_message(input, &request).await
}

/// The model to ask for, with its lowest reasoning effort.
fn codex_model(models: &[Value]) -> (Option<String>, Option<String>) {
    let name = |model: &Value| model["model"].as_str().unwrap_or_default().to_string();
    let chosen = SMALL_CODEX_MODELS
        .iter()
        .find_map(|small| models.iter().find(|model| name(model).contains(small)));
    let lowest = chosen.and_then(|model| {
        let offered: Vec<_> = model["supportedReasoningEfforts"]
            .as_array()?
            .iter()
            .filter_map(|effort| effort["reasoningEffort"].as_str())
            .collect();
        ["none", "minimal", "low"]
            .into_iter()
            .find(|effort| offered.contains(effort))
            .map(str::to_string)
    });
    (chosen.map(name), lowest)
}

// Framing ----------------------------------------------------------------------

async fn send(input: &mut ChildStdin, frame: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(frame)?;
    line.push(b'\n');
    input.write_all(&line).await?;
    input.flush().await?;
    Ok(())
}

/// Reads whole lines in a task of its own, so waiting for one can be interrupted.
fn lines(mut output: BufReader<ChildStdout>) -> mpsc::Receiver<Value> {
    let (sender, receiver) = mpsc::channel(256);
    tokio::spawn(async move {
        let mut line = String::new();
        while matches!(output.read_line(&mut line).await, Ok(read) if read > 0) {
            if let Ok(frame) = serde_json::from_str(&line) {
                if sender.send(frame).await.is_err() {
                    break;
                }
            }
            line.clear();
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_gets_the_smallest_model_it_offers_at_its_lowest_effort() {
        let models = [
            json!({"model": "big", "supportedReasoningEfforts": [{"reasoningEffort": "low"}]}),
            json!({"model": "big-mini", "supportedReasoningEfforts": [
                {"reasoningEffort": "medium"}, {"reasoningEffort": "low"}]}),
        ];
        assert_eq!(
            codex_model(&models),
            (Some("big-mini".into()), Some("low".into()))
        );
        assert_eq!(codex_model(&models[..1]), (None, None));
    }

    /// Stops a question at once, asks another, and returns what was heard of that one.
    #[cfg(unix)]
    async fn stop_and_ask_again(kind: BackendKind, program: &str, first: &str) -> String {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("program");
        std::fs::write(&script, program).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let choice = Choice {
            kind,
            command: script.to_string_lossy().into(),
            args: vec![],
            env: vec![],
        };
        let mut voice = Voice::start(choice, "briefing".into());
        for (turn, text) in [(1, first), (2, "where are you?")] {
            let text = text.to_string();
            assert!(voice.say(Say::Ask { turn, text }));
            if turn == 1 {
                assert!(voice.say(Say::Stop));
            }
        }
        let heard = async {
            let mut answer = String::new();
            loop {
                match voice.heard.recv().await.unwrap() {
                    Heard::Text { turn: 2, text } => answer.push_str(&text),
                    Heard::Done { turn: 2 } => return answer,
                    Heard::Lost(error) => panic!("{error}"),
                    _ => {}
                }
            }
        };
        let answer = tokio::time::timeout(Duration::from_secs(20), heard)
            .await
            .expect("the second question waits for the stopped one");

        // A third one shows that the session is still in step.
        let text = "and now?".to_string();
        assert!(voice.say(Say::Ask { turn: 3, text }));
        loop {
            match voice.heard.recv().await.unwrap() {
                Heard::Done { turn: 3 } => break,
                Heard::Lost(error) => panic!("{error}"),
                _ => {}
            }
        }
        drop(voice);
        for _ in 0..200 {
            if !std::path::Path::new(&answer).exists() {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{answer} was left behind");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_can_be_stopped_before_it_names_the_turn() {
        let program = include_str!("tests/codex.py");
        let answer = stop_and_ask_again(BackendKind::Codex, program, "stop me").await;
        // The note only, not the final message that repeats it.
        assert!(answer.contains("red-flare-"), "{answer}");
        assert!(!answer.contains("again"), "{answer}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_answers_the_next_question_after_a_stop() {
        let program = include_str!("tests/claude.py");
        // The first one is running, or still in the queue, where it ends without a result.
        for first in ["stop me", "cancel me"] {
            let answer = stop_and_ask_again(BackendKind::Claude, program, first).await;
            assert!(answer.contains("red-flare-"), "{answer}");
            assert!(!answer.contains("late"), "{answer}");
        }
    }
}
