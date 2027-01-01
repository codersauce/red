use super::*;
use crate::agent_tools::{editor_tool_channel, EditorToolHost, PendingEditorTool};

fn with(approval: Value, sandbox: &str) -> Settings {
    Settings {
        approval,
        sandbox: json!({"type": sandbox}),
        custom_profile: false,
    }
}

#[test]
fn a_command_runs_asks_or_is_refused_as_codex_would() {
    use Verdict::{Clear, Forbidden, Prompt, Unknown};
    let granular = json!({"granular": {"rules": false, "sandbox_approval": true}});
    for (approval, sandbox, command, verdict, expected) in [
        (
            json!("on-request"),
            "workspaceWrite",
            "cargo test",
            Clear,
            "run",
        ),
        (
            json!("on-request"),
            "workspaceWrite",
            "rm -rf target",
            Clear,
            "ask",
        ),
        (
            json!("on-request"),
            "workspaceWrite",
            "git push",
            Prompt,
            "ask",
        ),
        (
            json!("on-request"),
            "workspaceWrite",
            "x $(y)",
            Unknown,
            "ask",
        ),
        (
            json!("on-request"),
            "workspaceWrite",
            "curl x",
            Forbidden,
            "forbidden",
        ),
        (
            json!("on-request"),
            "dangerFullAccess",
            "cargo test",
            Clear,
            "run",
        ),
        (
            json!("on-request"),
            "dangerFullAccess",
            "rm -f x",
            Clear,
            "ask",
        ),
        (json!("untrusted"), "readOnly", "cargo test", Clear, "ask"),
        (json!("never"), "workspaceWrite", "cargo test", Clear, "run"),
        (
            json!("never"),
            "workspaceWrite",
            "rm -rf target",
            Clear,
            "refuse",
        ),
        (
            json!("never"),
            "workspaceWrite",
            "git push",
            Prompt,
            "refuse",
        ),
        (
            json!("never"),
            "workspaceWrite",
            "x $(y)",
            Unknown,
            "refuse",
        ),
        (
            json!("never"),
            "dangerFullAccess",
            "rm -rf target",
            Clear,
            "run",
        ),
        (
            json!("never"),
            "dangerFullAccess",
            "git push",
            Prompt,
            "refuse",
        ),
        (
            json!("never"),
            "dangerFullAccess",
            "curl x",
            Forbidden,
            "forbidden",
        ),
        (
            granular.clone(),
            "workspaceWrite",
            "cargo test",
            Clear,
            "run",
        ),
        (granular, "workspaceWrite", "git push", Prompt, "refuse"),
        // Settings of a later Codex.
        (
            json!("sometimes"),
            "workspaceWrite",
            "cargo test",
            Clear,
            "refuse",
        ),
        (Value::Null, "workspaceWrite", "cargo test", Clear, "refuse"),
    ] {
        let decision = with(approval.clone(), sandbox).decide(command, None, verdict);
        let kind = match &decision {
            Decision::Run => "run",
            Decision::Ask(_) => "ask",
            Decision::Refuse(reason) if reason.contains(OWN_SHELL) => "refuse",
            Decision::Refuse(_) => "forbidden",
        };
        assert_eq!(kind, expected, "{approval} {sandbox} {command} {verdict:?}");
    }
}

#[test]
fn a_permission_profile_of_the_users_own_is_left_to_codex() {
    let thread = |profile: Value| {
        json!({
            "approvalPolicy": "never",
            "sandbox": {"type": "dangerFullAccess"},
            "activePermissionProfile": profile
        })
    };
    for (profile, runs) in [
        (Value::Null, true),
        (json!({"id": ":workspace"}), true),
        (json!({"id": "careful", "extends": ":workspace"}), false),
        (json!({}), true),
        (json!({"id": 7}), false),
    ] {
        let thread = thread(profile);
        let decision = settings(&thread, &thread["sandbox"]).decide("ls", None, Verdict::Clear);
        assert_eq!(decision == Decision::Run, runs, "{thread}");
    }
    let nothing = settings(&json!({"approvalPolicy": "never"}), &Value::Null);
    assert!(matches!(
        nothing.decide("ls", None, Verdict::Clear),
        Decision::Refuse(_)
    ));
}

#[test]
fn only_lines_of_plain_words_are_split_into_commands() {
    let words = |lines: &[&str]| -> Option<Vec<Vec<String>>> {
        let split = |line: &&str| line.split('+').map(str::to_string).collect();
        Some(lines.iter().map(split).collect())
    };
    for (script, expected) in [
        ("cargo test --all", words(&["cargo+test+--all"])),
        (
            "cd a && make | tee 'my log'; ls || true",
            words(&["cd+a", "make", "tee+my log", "ls", "true"]),
        ),
        (
            "cargo test --features=a \"b;c\"",
            words(&["cargo+test+--features=a+b;c"]),
        ),
        ("cargo test 2>&1", None),
        ("X=1 make", None),
        ("if true; then curl x; fi", None),
        ("while true; do curl x; done", None),
        ("not curl x", None),
        ("echo if then", words(&["echo+if+then"])),
        ("make &", None),
        ("make |& tee", None),
        ("make &&& x", None),
        ("echo $HOME", None),
        ("echo \"$HOME\"", None),
        ("echo `id`", None),
        ("(cd a)", None),
        ("ls *.rs", None),
        ("a\nb", None),
        ("a \\; b", None),
        ("a &&", None),
        ("echo 'open", None),
        ("", None),
    ] {
        assert_eq!(plain_commands(script), expected, "{script:?}");
    }
}

#[test]
fn deleting_by_force_and_sudo_are_found_anywhere() {
    for script in [
        "rm -rf x",
        "rm -r -f x",
        "/bin/rm --force x",
        "make && rm -fr x",
        "echo $(sudo id)",
        "bash -c 'rm -f x'",
        "sudo ls",
        "SUDO ls",
        "\u{17f}udo ls",
        "/bin/RM -f x",
    ] {
        assert!(tools::looks_destructive(script), "{script}");
    }
    for script in ["rm x", "cargo rm serde", "farm -f", "ls -f", "rm -r x"] {
        assert!(!tools::looks_destructive(script), "{script}");
    }
}

#[test]
fn quotes_and_escapes_do_not_hide_a_destructive_command() {
    for script in [
        r"s\udo x",
        "s''udo x",
        "s\"ud\"o x",
        "r''m -r\"f\" x",
        r"$'\x73udo' x",
        r"\rm \-rf x",
    ] {
        assert!(tools::looks_destructive(script), "{script}");
    }
}

#[test]
fn a_line_that_the_users_shell_may_read_differently_is_asked_about() {
    let doubt = shell_line::read(Some("fish"), r"ec\x68o a");
    let sure = shell_line::read(Some("fish"), "echo a");
    let decide = |approval: &str, sandbox, reading, verdict| {
        with(json!(approval), sandbox).decide("echo a", Some(reading), verdict)
    };
    for approval in ["on-request", "on-failure", "untrusted"] {
        for sandbox in ["workspaceWrite", "dangerFullAccess"] {
            let decision = decide(approval, sandbox, &doubt, Verdict::Clear);
            assert!(matches!(decision, Decision::Ask(_)), "{decision:?}");
        }
    }
    let decision = decide("on-request", "workspaceWrite", &sure, Verdict::Clear);
    assert_eq!(decision, Decision::Run);
    let decision = decide("never", "workspaceWrite", &doubt, Verdict::Clear);
    assert!(matches!(decision, Decision::Refuse(_)), "{decision:?}");
    // Nothing is asked about here, unless the user has rules.
    let decision = decide("never", "dangerFullAccess", &doubt, Verdict::Clear);
    assert_eq!(decision, Decision::Run);
    let decision = decide("never", "dangerFullAccess", &doubt, Verdict::Unknown);
    assert!(matches!(decision, Decision::Refuse(_)), "{decision:?}");
}

/// A stand-in for `codex execpolicy check` that records what it was asked.
#[cfg(unix)]
fn checker(root: &Path, answer: &str, rules: &str) -> RuleChecker {
    let codex = root.join("codex");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> {}/asked\n{answer}\n",
        root.display()
    );
    crate::test_program::write_program(&codex, script);
    let home = root.join("home");
    std::fs::create_dir_all(home.join("rules")).unwrap();
    if !rules.is_empty() {
        std::fs::write(home.join("rules/default.rules"), rules).unwrap();
    }
    RuleChecker {
        command: codex,
        environment: HashMap::from([("CODEX_HOME".into(), home.into())]),
        root: root.to_path_buf(),
        command_timeout: COMMAND_CHECK_TIMEOUT,
        line_timeout: LINE_CHECK_TIMEOUT,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn rules_are_checked_for_every_command_and_doubt_is_reported() {
    let forbid_curl = r#"case "$*" in *curl*) echo '{"decision":"forbidden"}';; *) echo '{"matchedRules":[]}';; esac"#;
    // Fails for any other command.
    let some_fail = r#"case "$*" in
        *"-- curl "*) echo '{"decision":"forbidden"}';;
        *"-- git "*) echo '{"decision":"prompt"}';;
        *"-- make "*) echo oops;;
        *"-- hang "*) exec sleep 60;;
        *) exit 1;;
    esac"#;
    let blocking = r#"prefix_rule(pattern=["curl"], decision="forbidden")"#;
    let allowing = r#"prefix_rule(pattern=["cargo"], decision="allow")"#;
    for (answer, rules, script, expected) in [
        ("exit 1", "", "curl x", Verdict::Clear),
        (
            forbid_curl,
            blocking,
            "cargo test && curl x",
            Verdict::Forbidden,
        ),
        (forbid_curl, blocking, "cargo test", Verdict::Clear),
        // Only a shell knows what this runs.
        (forbid_curl, blocking, "cargo $(x)", Verdict::Unknown),
        (
            forbid_curl,
            blocking,
            "if true; then cargo x; fi",
            Verdict::Unknown,
        ),
        (forbid_curl, allowing, "cargo $(x)", Verdict::Clear),
        ("exit 1", allowing, "cargo test", Verdict::Unknown),
        ("echo oops", allowing, "cargo test", Verdict::Unknown),
        (
            r#"echo '{"decision":"later"}'"#,
            allowing,
            "cargo test",
            Verdict::Unknown,
        ),
        (
            r#"echo '{"decision":"prompt"}'"#,
            allowing,
            "cargo test",
            Verdict::Prompt,
        ),
        // A failed check never hides what the rules say about another command.
        (
            some_fail,
            blocking,
            "curl x && cargo test",
            Verdict::Forbidden,
        ),
        (
            some_fail,
            blocking,
            "cargo test && curl x",
            Verdict::Forbidden,
        ),
        (some_fail, blocking, "make x; curl x", Verdict::Forbidden),
        (
            some_fail,
            blocking,
            "git push && cargo test",
            Verdict::Prompt,
        ),
        (
            some_fail,
            blocking,
            "cargo test | git push",
            Verdict::Prompt,
        ),
        (
            some_fail,
            blocking,
            "git push && curl x",
            Verdict::Forbidden,
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let verdict = checker(root.path(), answer, rules).check(script).await;
        assert_eq!(verdict, expected, "{script} {answer}");
    }

    // A project's rules count too.
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".codex/rules")).unwrap();
    std::fs::write(root.path().join(".codex/rules/team.rules"), blocking).unwrap();
    let checker = checker(root.path(), forbid_curl, "");
    assert_eq!(checker.check("curl x").await, Verdict::Forbidden);
    let asked = std::fs::read_to_string(root.path().join("asked")).unwrap();
    assert!(asked.contains("team.rules -- curl x"), "{asked}");
    // After a refusal, nothing else is asked.
    let verdict = checker.check("curl x && cargo test").await;
    assert_eq!(verdict, Verdict::Forbidden);
    let asked = std::fs::read_to_string(root.path().join("asked")).unwrap();
    assert!(!asked.contains("cargo"), "{asked}");

    // A hanging check hides nothing either, until the time for the whole line is up.
    let (one, line) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let limit = Duration::from_secs(5);
    let one_hangs = RuleChecker {
        command_timeout: limit,
        ..self::checker(one.path(), some_fail, blocking)
    };
    let line_hangs = RuleChecker {
        command_timeout: limit * 100,
        line_timeout: limit,
        ..self::checker(line.path(), some_fail, blocking)
    };
    let started = Instant::now();
    let verdicts = tokio::join!(
        one_hangs.check("hang x && curl x"),
        line_hangs.check("git push && hang x && curl x")
    );
    assert_eq!(verdicts, (Verdict::Forbidden, Verdict::Prompt));
    assert!(started.elapsed() < limit * 8, "{:?}", started.elapsed());
    let asked = std::fs::read_to_string(line.path().join("asked")).unwrap();
    assert!(!asked.contains("curl"), "{asked}");
    // What nobody had time to check is a doubt.
    let no_time = RuleChecker {
        line_timeout: Duration::ZERO,
        ..self::checker(one.path(), forbid_curl, blocking)
    };
    assert_eq!(no_time.check("cargo test").await, Verdict::Unknown);
}

fn thread(settings: Settings, root: &Path) -> HashMap<String, Session> {
    let terminals = Terminals {
        rules: Arc::new(RuleChecker {
            command: "/nonexistent".into(),
            environment: HashMap::from([("CODEX_HOME".into(), root.join("none").into())]),
            root: root.to_path_buf(),
            command_timeout: COMMAND_CHECK_TIMEOUT,
            line_timeout: LINE_CHECK_TIMEOUT,
        }),
        settings,
        running: HashMap::new(),
    };
    let session = Session {
        native: Some(native::NativeTurn::default()),
        terminals: Some(terminals),
        model_info: None,
        cwd: root.to_path_buf(),
        active_turn: Some("turn".into()),
        red_turn: Some(TurnId::mint()),
        pending_interrupt_turn_id: None,
        cancelled: Arc::new(AtomicBool::new(false)),
        allow_sensitive_paths: false,
        kind: SessionKind::Agent,
    };
    HashMap::from([("thread".to_string(), session)])
}

struct Call {
    tools: mpsc::Receiver<PendingEditorTool>,
    answers: mpsc::Receiver<InternalEvent>,
}

impl Call {
    async fn new(sessions: &mut HashMap<String, Session>, arguments: Value) -> Self {
        let (sender, tools) = editor_tool_channel(1);
        let host = Arc::new(Mutex::new(EditorToolHost::new(sender)));
        let (internal, answers) = mpsc::channel(1);
        let message = json!({"id": 1, "method": "item/tool/call", "params": {
            "threadId": "thread", "turnId": "turn", "tool": "run_in_terminal",
            "arguments": arguments
        }});
        let mut output = Vec::new();
        handle_tool_call(message, &mut output, sessions, host, internal)
            .await
            .unwrap();
        assert!(output.is_empty(), "{}", String::from_utf8_lossy(&output));
        Self { tools, answers }
    }

    async fn answer(mut self) -> std::result::Result<Value, String> {
        match self.answers.recv().await {
            Some(InternalEvent::ToolResult { result, .. }) => result,
            _ => panic!("no result"),
        }
    }
}

#[tokio::test]
async fn an_allowed_command_reaches_the_editor_and_a_refused_one_does_not() {
    let root = tempfile::tempdir().unwrap();
    let mut sessions = thread(with(json!("never"), "workspaceWrite"), root.path());
    let mut call = Call::new(&mut sessions, json!({"command": "cargo test"})).await;
    let tool = call.tools.recv().await.unwrap();
    assert!(matches!(
        &tool.request.call,
        EditorToolCall::RunInTerminal { command, .. } if command == "cargo test"
    ));
    tool.response.send(Ok(json!({"ok": true}))).unwrap();
    assert_eq!(call.answer().await.unwrap()["ok"], true);

    for arguments in [
        json!({"command": "rm -rf target"}),
        json!({"command": "echo \u{202e}x"}),
        json!({"command": "ls", "sandbox": "none"}),
    ] {
        let mut call = Call::new(&mut sessions, arguments.clone()).await;
        assert!(call.tools.recv().await.is_none(), "{arguments}");
        assert!(call.answer().await.is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_rule_holds_for_what_the_users_shell_makes_of_a_line() {
    let root = tempfile::tempdir().unwrap();
    let forbid_curl = r#"case "$*" in *"-- curl "*) echo '{"decision":"forbidden"}';; *) echo '{"matchedRules":[]}';; esac"#;
    let blocking = r#"prefix_rule(pattern=["curl"], decision="forbidden")"#;
    let checker = checker(root.path(), forbid_curl, blocking);
    for (shell, line, expected) in [
        ("fish", r"c\x75rl a", Verdict::Forbidden),
        ("bash", r"$'\x63url' a", Verdict::Forbidden),
        ("fish", r"ec\x68o a", Verdict::Unknown),
        ("tcsh", "echo a", Verdict::Unknown),
        ("fish", "echo a", Verdict::Clear),
    ] {
        let reading = shell_line::read(Some(shell), line);
        let verdict = checker.check_reading(line, &reading).await;
        assert_eq!(verdict, expected, "{shell}: {line}");
    }
}

#[tokio::test]
async fn a_line_for_the_users_terminal_is_read_for_the_shell_there() {
    let root = tempfile::tempdir().unwrap();
    let mut sessions = thread(with(json!("on-request"), "workspaceWrite"), root.path());
    for (shell, line, asks) in [
        (json!("fish"), r"ec\x68o a", true),
        (json!("fish"), r"s\x75do a", true),
        (json!("fish"), "echo a", false),
        (json!("zsh"), "echo a # b", true),
        (json!("tcsh"), "echo a", true),
        (json!(null), "echo a", true),
    ] {
        let arguments = json!({"command": line, "terminal": "@shell"});
        let mut call = Call::new(&mut sessions, arguments).await;
        let list = call.tools.recv().await.unwrap();
        assert!(matches!(
            list.request.call,
            EditorToolCall::ListTerminals {}
        ));
        let terminals = json!({"the_users": [{"terminal": "@shell", "shell": shell}]});
        list.response.send(Ok(terminals)).unwrap();
        let mut tool = call.tools.recv().await.unwrap();
        if asks {
            let EditorToolCall::ApproveNative { message, .. } = &tool.request.call else {
                panic!("{line}: {:?}", tool.request.call);
            };
            assert!(message.contains("how your shell reads"), "{message}");
            tool.response.send(Ok(json!({"approved": true}))).unwrap();
            tool = call.tools.recv().await.unwrap();
        }
        let EditorToolCall::RunInTerminal { read_for, .. } = &tool.request.call else {
            panic!("{line}: {:?}", tool.request.call);
        };
        assert_eq!(read_for.as_deref(), shell.as_str());
        tool.response.send(Ok(json!({"ok": true}))).unwrap();
        assert_eq!(call.answer().await.unwrap()["ok"], true);
    }
}

#[tokio::test]
async fn a_question_shows_the_command_and_a_declined_one_never_runs() {
    let root = tempfile::tempdir().unwrap();
    let mut sessions = thread(with(json!("on-request"), "workspaceWrite"), root.path());
    let command = json!({"command": "rm -rf target", "directory": "sub"});
    for approve in [false, true] {
        let mut call = Call::new(&mut sessions, command.clone()).await;
        let question = call.tools.recv().await.unwrap();
        let EditorToolCall::ApproveNative {
            message, command, ..
        } = &question.request.call
        else {
            panic!("{:?}", question.request.call);
        };
        assert_eq!(command.as_deref(), Some("rm -rf target"));
        for part in ["delete files", "Codex's sandbox", "\"sub\""] {
            assert!(message.contains(part), "{message}");
        }
        let answer = json!({"approved": approve});
        question.response.send(Ok(answer)).unwrap();
        if approve {
            let tool = call.tools.recv().await.unwrap();
            assert!(tool.request.call.is_terminal());
        } else {
            assert!(call.tools.recv().await.is_none());
            assert_eq!(call.answer().await.unwrap()["declined"], true);
        }
    }
}

#[tokio::test]
async fn a_thread_without_terminals_points_the_agent_to_its_own_shell() {
    let root = tempfile::tempdir().unwrap();
    let mut sessions = thread(with(json!("never"), "workspaceWrite"), root.path());
    sessions.get_mut("thread").unwrap().terminals = None;
    let (sender, _tools) = editor_tool_channel(1);
    let (internal, _answers) = mpsc::channel(1);
    let message = json!({"id": 1, "params": {
        "threadId": "thread", "turnId": "turn", "tool": "read_terminal",
        "arguments": {"terminal": "main"}
    }});
    let host = Arc::new(Mutex::new(EditorToolHost::new(sender)));
    let mut output = Vec::new();
    handle_tool_call(message, &mut output, &mut sessions, host, internal)
        .await
        .unwrap();
    assert!(String::from_utf8(output).unwrap().contains("own shell"));
}

fn sent(output: &mut Vec<u8>) -> Vec<Value> {
    String::from_utf8(std::mem::take(output))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn a_command_streams_through_codex_with_the_threads_sandbox() {
    let root = tempfile::tempdir().unwrap();
    let mut sessions = thread(with(json!("never"), "readOnly"), root.path());
    // The user changed the sandbox after the conversation started.
    let changed = json!({"threadId": "thread", "threadSettings": {
        "approvalPolicy": "on-request",
        "sandboxPolicy": {"type": "workspaceWrite", "networkAccess": false}
    }});
    settings_updated(&changed, &mut sessions);
    let (mut pending, mut next_id, mut wire) = (HashMap::new(), 1, Vec::new());
    let (mut remote, process, _requests) = crate::embedded_terminal::RemoteProcess::channel();
    let command = TerminalCommand {
        command: "cargo test".into(),
        directory: root.path().join("sub"),
        cols: 80,
        rows: 24,
    };
    start(
        "thread".into(),
        "red-1".into(),
        command.clone(),
        process,
        &mut wire,
        &mut pending,
        &mut sessions,
        &mut next_id,
    )
    .await
    .unwrap();
    let request = sent(&mut wire).remove(0);
    let params = &request["params"];
    assert_eq!(request["method"], "command/exec");
    assert_eq!(params["command"][1], "-lc");
    assert_eq!(params["command"][2], "cargo test");
    assert_eq!(params["cwd"], json!(root.path().join("sub")));
    assert_eq!(params["size"], json!({"cols": 80, "rows": 24}));
    assert_eq!(params["sandboxPolicy"]["type"], "workspaceWrite");
    for flag in ["tty", "disableTimeout", "disableOutputCap"] {
        assert_eq!(params[flag], true, "{flag}");
    }

    for (request, method) in [
        (ProcessControl::Input(b"y\r".to_vec()), "command/exec/write"),
        (
            ProcessControl::Resize { cols: 90, rows: 20 },
            "command/exec/resize",
        ),
        (ProcessControl::Stop, "command/exec/terminate"),
    ] {
        control("red-1".into(), request, &mut wire, &sessions, &mut next_id)
            .await
            .unwrap();
        let message = sent(&mut wire).remove(0);
        assert_eq!(message["method"], method);
        assert_eq!(message["params"]["processId"], "red-1");
    }

    let delta = json!({"processId": "red-1", "deltaBase64": STANDARD.encode("ok\r\n")});
    output(&delta, &sessions).await;
    // Another client's command, and one Red cannot read.
    output(
        &json!({"processId": "other", "deltaBase64": "eA=="}),
        &sessions,
    )
    .await;
    output(
        &json!({"processId": "red-1", "deltaBase64": "?"}),
        &sessions,
    )
    .await;
    assert_eq!(remote.output.try_recv().unwrap(), b"ok\r\n");
    assert!(remote.output.try_recv().is_err());
    ended(
        "thread",
        "red-1",
        &json!({"result": {"exitCode": 101}}),
        &mut sessions,
    )
    .await;
    assert_eq!(remote.exit.try_recv(), Ok(ExitStatus { code: 101 }));

    // Nothing is sent about a command that is over.
    control(
        "red-1".into(),
        ProcessControl::Stop,
        &mut wire,
        &sessions,
        &mut next_id,
    )
    .await
    .unwrap();
    assert!(wire.is_empty());

    // Closing the conversation ends what it left running, and an error is explained.
    let (mut remote, process, _requests) = crate::embedded_terminal::RemoteProcess::channel();
    start(
        "thread".into(),
        "red-2".into(),
        command,
        process,
        &mut wire,
        &mut pending,
        &mut sessions,
        &mut next_id,
    )
    .await
    .unwrap();
    wire.clear();
    stop_all("thread", &mut wire, &sessions, &mut next_id)
        .await
        .unwrap();
    assert_eq!(sent(&mut wire)[0]["method"], "command/exec/terminate");
    let error = json!({"error": {"message": "no sandbox"}});
    ended("thread", "red-2", &error, &mut sessions).await;
    let text = String::from_utf8(remote.output.try_recv().unwrap()).unwrap();
    assert!(text.contains("no sandbox"), "{text}");
    assert_eq!(remote.exit.try_recv(), Ok(ExitStatus { code: 126 }));
}

#[tokio::test]
async fn terminals_are_offered_only_where_codex_leaves_the_rules_to_red() {
    let root = tempfile::tempdir().unwrap();
    let spec = |native| {
        let mut spec = CodexProcessSpec::new("codex", root.path());
        spec.policy = spec.policy.with_native_execution(native);
        spec
    };
    assert!(RuleChecker::new(&spec(false)).is_none());
    let rules = RuleChecker::new(&spec(true));
    let available = crate::embedded_terminal::AVAILABLE && !cfg!(windows);
    assert_eq!(rules.is_some(), available);
    let Some(rules) = rules else { return };

    for (requirements, offered) in [
        (Value::Null, true),
        (json!({"allowedSandboxModes": ["read-only"]}), false),
        (json!({"featureRequirements": {"hooks": true}}), false),
    ] {
        let mut harness = golden_support::Harness::new();
        harness.policy = harness.policy.with_native_execution(true);
        harness.policy.terminals = Some(Arc::new(rules.clone()));
        let cwd = root.path().to_path_buf();
        harness.command(CodexCommand::NewSession { cwd }).await;
        let mut names = Vec::new();
        harness
            .serve(|method, params| match method {
                "config/read" => json!({"result": {"config": {"mcp_servers": {}}}}),
                "configRequirements/read" => json!({"result": {"requirements": requirements}}),
                "thread/start" => {
                    let tools = params["dynamicTools"].as_array().unwrap();
                    names.extend(tools.iter().map(|tool| tool["name"].clone()));
                    json!({"result": {"thread": {"id": "t"}, "approvalPolicy": "never",
                        "sandbox": {"type": "readOnly"}}})
                }
                other => panic!("unexpected {other}"),
            })
            .await;
        for name in ["run_in_terminal", "read_terminal", "stop_terminal"] {
            assert_eq!(
                names.contains(&json!(name)),
                offered,
                "{requirements} {name}"
            );
        }
        assert_eq!(harness.has_terminals("t"), offered);
    }
}
