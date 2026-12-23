use super::*;
use crate::editor::{PickerCallback, PluginRequest};
use serde_json::json;

const PICKER: &str = include_str!("templates/picker.lua");

#[tokio::test]
async fn coroutine_picker_selects_original_buffer_or_cancels_and_drops_stale_results() {
    let mut runtime = Runtime::new();
    runtime
        .load_lua_at("example", "picker.lua", PICKER)
        .unwrap();
    for mode in ["select", "cancel", "reload", "syntax_error"] {
        runtime.execute_command("JumpBuffer").await.unwrap();
        let Some(PluginRequest::EditorInfo(id)) = runtime.try_recv_request() else {
            panic!("expected editor info")
        };
        runtime
            .resolve_request(id, json!({"buffers":[{"id":42,"name":"雪.rs"}]}))
            .await
            .unwrap();
        let Some(PluginRequest::OpenCallbackPicker {
            handle, mut items, ..
        }) = runtime.try_recv_request()
        else {
            panic!("expected picker")
        };
        let item = items.remove(0);
        assert_eq!(item.label, "雪.rs");
        match mode {
            "reload" => {
                runtime
                    .load_lua_at("example", "picker.lua", PICKER)
                    .unwrap();
                assert!(runtime.try_recv_request().is_some());
                assert!(runtime.picker_plugin(handle).is_none());
            }
            "syntax_error" => assert!(runtime
                .load_lua_at("example", "picker.lua", "local =!")
                .is_err()),
            _ => (),
        }
        let kind = if mode == "cancel" {
            PickerCallback::Cancelled
        } else {
            PickerCallback::Selected(item)
        };
        runtime.notify_picker(handle, kind).unwrap();
        if mode == "select" || mode == "syntax_error" {
            assert!(matches!(
                runtime.try_recv_request(),
                Some(PluginRequest::Action(
                    crate::editor::Action::OpenBufferById(42)
                ))
            ));
        }
        assert!(runtime.try_recv_request().is_none());
    }
}

#[tokio::test]
async fn confirm_marks_the_dialog_destructive_only_when_asked() {
    let mut runtime = Runtime::new();
    runtime
        .load_lua_at(
            "example",
            "confirm.lua",
            r#"
            local red = require("red")
            for name, destructive in pairs { Delete = true, Send = false } do
                red.command {
                    name = name,
                    title = name,
                    run = function(ctx)
                        local agreed = ctx.ui.confirm {
                            title = name, message = "Continue?", destructive = destructive,
                        }
                        red.ui.message(tostring(agreed))
                    end,
                }
            end
            "#,
        )
        .unwrap();
    for (command, expected) in [("Delete", true), ("Send", false)] {
        runtime.execute_command(command).await.unwrap();
        let Some(PluginRequest::OpenCallbackConfirmation {
            handle, options, ..
        }) = runtime.try_recv_request()
        else {
            panic!("expected confirmation")
        };
        assert_eq!(options.destructive, expected, "{command}");
        runtime
            .notify_picker(handle, PickerCallback::Cancelled)
            .unwrap();
        assert!(matches!(
            runtime.try_recv_request(),
            Some(PluginRequest::Action(crate::editor::Action::Print(text))) if text == "false"
        ));
    }
}

#[test]
fn limits_apply_to_initialization_and_resumed_threads() {
    for (src, reason) in [
        ("while true do end", "budget"),
        ("return string.rep('x',70*1024*1024)", "memory"),
        ("require('../external')", "invalid package-local"),
        ("return io.open('x')", "nil"),
        ("return package.loadlib('x','y')", "nil"),
    ] {
        let err = Plugin::prepare("p", "limit.lua", src)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains(reason), "{src}: {err}");
    }
}

#[tokio::test]
async fn resumed_budget_failure_only_quarantines_its_owner() {
    use crate::plugin::{PluginRegistry, PluginStatus};
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("limited.lua");
    std::fs::write(
        &file,
        r#"require('red').command{name='Start',run=function(ctx)
        ctx.buffers.list()
        while true do end
    end}"#,
    )
    .unwrap();
    let mut reg = PluginRegistry::new();
    let mut runtime = Runtime::new();
    reg.add("limited", file.to_str().unwrap());
    reg.add("theme", "red-bundled:///plugins/theme_browser.lua");
    reg.initialize(&mut runtime).await.unwrap();
    reg.execute(&mut runtime, "Start").await.unwrap();
    let Some(PluginRequest::EditorInfo(id)) = runtime.try_recv_request() else {
        panic!()
    };
    reg.resolve_request(&mut runtime, id, json!({"buffers":[]}))
        .await
        .unwrap();
    assert!(
        matches!(&reg.statuses()["limited"],PluginStatus::Quarantined{diagnostic,..} if diagnostic.contains("budget"))
    );
    assert_eq!(
        runtime.command_plugin("ThemeBrowser").as_deref(),
        Some("theme")
    );
}

#[cfg(unix)]
#[test]
fn modules_cannot_read_a_symlink_outside_the_package() {
    let dir = tempfile::tempdir().unwrap();
    let outer = tempfile::tempdir().unwrap();
    let file = outer.path().join("external.lua");
    std::fs::write(&file, "return {}").unwrap();
    std::os::unix::fs::symlink(file, dir.path().join("module.lua")).unwrap();
    assert!(Plugin::prepare(
        "p",
        dir.path().join("init.lua").to_str().unwrap(),
        "require('module')"
    )
    .is_err());
}

#[test]
fn json_boundary_preserves_explicit_values_and_rejects_cycles() {
    let vm = Plugin::prepare("p", "p.lua", "").unwrap();
    let values = json!({"list":[null,false,{},[],9_007_199_254_740_993_i64]});
    let lua = to_lua(&vm.lua, &HostValue::from_json(values.clone())).unwrap();
    assert_eq!(
        HostValue::to_host_json(&from_lua(&vm.lua, lua).unwrap()),
        values
    );
    let cycle = vm.lua.create_table().unwrap();
    cycle.set("loop", cycle.clone()).unwrap();
    assert!(from_lua(&vm.lua, Value::Table(cycle)).is_err());
}

#[tokio::test]
async fn reload_import_failure_drops_candidate_effects_and_preserves_old_handlers() {
    let mut r = Runtime::new();
    let old = r#"
        local red=require('red')
        local count=0
        red.command{name='Step',run=function(ctx) count=count+1;ctx.ui.message(tostring(count)) end}
        red.lifecycle('state_export',function() return {count=count} end)
    "#;
    let new = r#"
        local red=require('red')
        red.lifecycle('activate',function(ctx) ctx.ui.message('candidate');ctx.time.set_timeout(50) end)
        red.lifecycle('state_import',function(ctx,state) error('rejected '..state.count) end)
    "#;
    r.load_lua_at("p", "p.lua", old).unwrap();
    r.execute_command("Step").await.unwrap();
    r.try_recv_request().unwrap();
    assert!(r
        .load_lua_at("p", "p.lua", new)
        .unwrap_err()
        .to_string()
        .contains("rejected 1"));
    assert!(r.try_recv_request().is_none());
    assert_eq!(r.pending_timeout_count(), 0);
    r.execute_command("Step").await.unwrap();
    assert!(
        matches!(r.try_recv_request(),Some(PluginRequest::Action(crate::editor::Action::Print(s))) if s=="2")
    );
    let import = r#"red.lifecycle('state_import',function(_, state) count=state.count end)"#;
    r.load_lua_at("p", "p.lua", &format!("{old}\n{import}"))
        .unwrap();
    r.execute_command("Step").await.unwrap();
    assert!(
        matches!(r.try_recv_request(),Some(PluginRequest::Action(crate::editor::Action::Print(s))) if s=="3")
    );
}

#[test]
fn agent_invocations_use_pinned_source_and_enforce_grants_inputs_and_effects() {
    let mut r = Runtime::new();
    let source = include_str!("templates/agent.lua");
    r.load_lua_at("p", "p.lua", source).unwrap();
    let grants = vec!["p/CountBuffers".to_string()];
    let snapshot = json!({"buffers":[{"dirty":true},{"dirty":false}]});
    let get = |r: &Runtime, grants: &[String], args| {
        r.agent_invocation(grants, "p", "CountBuffers", args, snapshot.clone())
    };
    assert_eq!(r.agent_commands(&[]), json!([]));
    assert!(get(&r, &[], json!({})).is_err());
    assert!(get(&r, &grants, json!({"dirty":1})).is_err());
    let call = get(&r, &grants, json!({"dirty":true})).unwrap();
    let new = source.replace("return count", "ctx.ui.message('unexpected')\nreturn count");
    r.load_lua_at("p", "p.lua", &new).unwrap();
    let result = call.run().unwrap();
    assert_eq!(result["result"], 1);
    assert!(!r.is_active_generation("p", result["generation"].as_u64().unwrap()));
    let err = get(&r, &grants, json!({})).unwrap().run().unwrap_err();
    assert!(err.to_string().contains("read-only"));
    assert!(r.try_recv_request().is_none());
}

#[test]
fn published_symbols_have_unique_working_bindings() {
    let p = Plugin::prepare("test", "test.lua", "").unwrap();
    let mut set = HashSet::new();
    for entry in catalog::catalog() {
        assert!(set.insert(&entry.symbol));
        let (group, key) = if let Some((ns, key)) = entry.symbol.split_once('.') {
            (p.red.get::<Table>(ns).unwrap(), key)
        } else {
            (p.red.clone(), entry.symbol.as_str())
        };
        assert!(
            group.get::<Function>(key).is_ok(),
            "missing {}",
            entry.symbol
        );
        if let Some(host) = &entry.host {
            assert_eq!(catalog::lookup(host).unwrap().symbol, entry.symbol);
        }
    }
}

#[tokio::test]
async fn unloading_or_reloading_a_plugin_stops_its_companion() {
    const SOURCE: &str = r#"
        local red = require("red")
        red.command { name = "Ask", title = "Ask", description = "Asks.",
            run = function(ctx, args) red.process.companion("ask", {}) end }
    "#;
    let mut runtime = Runtime::new();
    runtime.load_lua_at("quiet", "quiet.lua", PICKER).unwrap();
    runtime.unload_plugin("quiet").unwrap();
    assert!(runtime.try_recv_request().is_none());

    for reload in [true, false] {
        runtime.load_lua_at("asking", "ask.lua", SOURCE).unwrap();
        while runtime.try_recv_request().is_some() {}
        runtime.execute_command("Ask").await.unwrap();
        assert!(matches!(
            runtime.try_recv_request(),
            Some(PluginRequest::CompanionCall { owner, .. }) if owner == "asking"
        ));
        if reload {
            runtime.load_lua_at("asking", "ask.lua", SOURCE).unwrap();
        } else {
            runtime.unload_plugin("asking").unwrap();
        }
        assert!(matches!(
            runtime.try_recv_request(),
            Some(PluginRequest::CompanionStop { owner }) if owner == "asking"
        ));
    }
}
