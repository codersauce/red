use husk::{CallContext, Engine, Limits, NativeError, NativeModule, OwnedValue, ReplOutcome};

#[derive(Debug, Default)]
struct AppState {
    calls: usize,
}

fn sample_module() -> husk::NativeModule<AppState> {
    NativeModule::builder("sample")
        .typed_function(
            "add",
            |context: &mut CallContext<'_, AppState>,
             left: i32,
             right: i32|
             -> Result<i32, NativeError> {
                context.data_mut().calls += 1;
                Ok(left + right)
            },
        )
        .build()
        .unwrap()
}

#[test]
fn external_embedder_compiles_once_instantiates_many_and_calls_typed_rust() {
    let engine = Engine::builder()
        .register_module(sample_module())
        .unwrap()
        .build()
        .unwrap();
    let compiled = engine
        .compile_source(
            "calculator",
            "scripts/calculator.hk",
            "fn main() -> i32 { return sample::add(20, 22); }",
        )
        .unwrap();

    let mut first = engine
        .instantiate(compiled.clone(), AppState::default())
        .unwrap();
    let mut second = engine.instantiate(compiled, AppState::default()).unwrap();

    assert_eq!(first.call("main", &[]).unwrap(), OwnedValue::I64(42));
    assert_eq!(first.data().calls, 1);
    assert_eq!(second.data().calls, 0);
    assert_eq!(second.call("main", &[]).unwrap(), OwnedValue::I64(42));
    assert_eq!(second.data().calls, 1);
    assert_ne!(first.generation(), second.generation());
}

#[test]
fn typed_conversion_failure_has_module_function_argument_and_source_context() {
    let engine = Engine::builder()
        .register_module(sample_module())
        .unwrap()
        .typecheck(false)
        .build()
        .unwrap();
    let compiled = engine
        .compile_source(
            "bad-call",
            "scripts/bad-call.hk",
            r#"fn main() { sample::add("not an integer", 2); }"#,
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, AppState::default()).unwrap();

    let error = instance.call("main", &[]).unwrap_err().to_string();
    assert!(error.contains("sample::add"), "{error}");
    assert!(error.contains("argument 0 expected I32"), "{error}");
    assert!(error.contains("scripts/bad-call.hk:1:"), "{error}");
}

#[test]
fn engine_rejects_duplicate_module_roots() {
    let error = Engine::builder()
        .register_module(sample_module())
        .unwrap()
        .register_module(sample_module())
        .err()
        .unwrap()
        .to_string();

    assert!(
        error.contains("duplicate native module `sample`"),
        "{error}"
    );
}

#[test]
fn native_execution_uses_semantic_local_ids_for_lexical_shadowing() {
    let engine = Engine::<()>::builder().build().unwrap();
    let compiled = engine
        .compile_source(
            "shadowing",
            "scripts/shadowing.hk",
            r#"
                fn main() -> i32 {
                    let value = 1;
                    {
                        let value = 2;
                    }
                    value
                }
            "#,
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    assert_eq!(instance.call("main", &[]).unwrap(), OwnedValue::I64(1));
}

#[test]
fn native_call_budget_stops_before_entering_an_extra_host_call() {
    let limits = Limits {
        native_calls_per_call: 1,
        ..Limits::default()
    };
    let engine = Engine::builder()
        .register_module(sample_module())
        .unwrap()
        .limits(limits)
        .build()
        .unwrap();
    let compiled = engine
        .compile_source(
            "budget",
            "scripts/budget.hk",
            r#"
                fn main() -> i32 {
                    sample::add(1, 2);
                    sample::add(20, 22)
                }
            "#,
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, AppState::default()).unwrap();

    let error = instance.call("main", &[]).unwrap_err().to_string();
    assert!(error.contains("host-call budget exhausted"), "{error}");
    assert_eq!(instance.data().calls, 1);
}

#[test]
fn lazy_range_iteration_is_bounded_by_the_instruction_budget() {
    let limits = Limits {
        instructions_per_call: 32,
        ..Limits::default()
    };
    let engine = Engine::<()>::builder().limits(limits).build().unwrap();
    let compiled = engine
        .compile_source(
            "lazy-range",
            "scripts/lazy-range.hk",
            r#"
                fn main() {
                    for value in 0..1000000000000 {}
                }
            "#,
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    let error = instance.call("main", &[]).unwrap_err().to_string();
    assert!(error.contains("instruction budget exhausted"), "{error}");
}

#[test]
fn completed_call_frames_release_non_escaping_heap_cells() {
    let limits = Limits {
        instructions_per_call: 10_000,
        max_heap_bytes: 16 * 1024,
        ..Limits::default()
    };
    let engine = Engine::<()>::builder().limits(limits).build().unwrap();
    let compiled = engine
        .compile_source(
            "frame-reclamation",
            "scripts/frame-reclamation.hk",
            r#"
                fn inspect(values: [i32]) -> i32 {
                    values.len()
                }

                fn main() -> i32 {
                    let values = [
                        0, 1, 2, 3, 4, 5, 6, 7, 8, 9,
                        10, 11, 12, 13, 14, 15, 16, 17, 18, 19,
                    ];
                    let total = 0;
                    for iteration in 0..200 {
                        total += inspect(values);
                    }
                    total
                }
            "#,
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    assert_eq!(instance.call("main", &[]).unwrap(), OwnedValue::I64(4_000));
}

#[test]
fn call_depth_and_detached_value_limits_are_enforced() {
    let limits = Limits {
        max_call_depth: 3,
        max_value_bytes: 128,
        ..Limits::default()
    };
    let engine = Engine::<()>::builder().limits(limits).build().unwrap();
    let compiled = engine
        .compile_source(
            "limits",
            "scripts/limits.hk",
            r#"
                fn recurse(value: i32) -> i32 {
                    if value == 0 {
                        return 0;
                    }
                    recurse(value - 1)
                }

                fn large() -> String {
                    "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
                }
            "#,
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    let depth_error = instance
        .call("recurse", &[OwnedValue::I32(10)])
        .unwrap_err()
        .to_string();
    assert!(depth_error.contains("call depth exceeded"), "{depth_error}");

    let value_error = instance.call("large", &[]).unwrap_err().to_string();
    assert!(
        value_error.contains("128-byte boundary limit"),
        "{value_error}"
    );
}

#[test]
fn native_handlers_can_retain_function_arguments_until_the_last_registration_ends() {
    use husk::{FunctionDescriptor, FunctionRef, HostValue, SemanticProfile, TypeDescriptor};
    let hook = NativeModule::<Vec<FunctionRef>>::builder("hook")
        .borrowing_function(
            FunctionDescriptor::new("retain", vec![], TypeDescriptor::Unit).unwrap(),
            |registrations, functions, args| {
                registrations.push(functions.retain(&args[0])?);
                Ok(HostValue::Unit)
            },
        )
        .build()
        .unwrap();
    let engine = Engine::builder()
        .register_module(hook)
        .unwrap()
        .semantic_profile(SemanticProfile::LegacyJavaScript)
        .typecheck(false)
        .limits(Limits {
            max_callback_roots: 1,
            ..Limits::default()
        })
        .build()
        .unwrap();
    let module = engine
        .compile_source(
            "test",
            "test.hk",
            r#"
        fn start() {
            let mut n = 1;
            let increment=|| { n+=1; n };
            hook::retain(increment);
            hook::retain(increment);
        }
    "#,
        )
        .unwrap();
    let mut state = Vec::new();
    let mut instance = engine.prepare("alias", module.clone()).unwrap();
    let start = instance.calls().function("start").unwrap();
    instance.calls().invoke(&mut state, &start, vec![]).unwrap();
    let first = state.pop().unwrap();
    let second = state.pop().unwrap();
    assert_eq!(
        instance.calls().invoke(&mut state, &first, vec![]).unwrap(),
        HostValue::Int(2)
    );
    drop(first);
    instance
        .with_snapshot(|mut calls| {
            assert_eq!(
                calls.invoke(&mut state, &second, vec![])?,
                HostValue::Int(3)
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        instance
            .calls()
            .invoke(&mut state, &second, vec![])
            .unwrap(),
        HostValue::Int(3)
    );
    let err = instance
        .calls()
        .invoke(&mut state, &start, vec![])
        .unwrap_err();
    assert!(err.to_string().contains("root limit"));
    let mut other = engine.prepare("alias", module).unwrap();
    for old in [&start, &second] {
        assert!(other.calls().invoke(&mut state, old, vec![]).is_err());
    }
    drop(second);
    let stale = instance
        .with_snapshot(|mut calls| {
            calls.invoke(&mut state, &start, vec![])?;
            Ok(state.pop().unwrap())
        })
        .unwrap();
    instance.calls().invoke(&mut state, &start, vec![]).unwrap();
    assert!(instance.calls().invoke(&mut state, &stale, vec![]).is_err());
}

#[test]
fn snapshot_values_cannot_invoke_or_pin_a_later_live_allocation() {
    let engine = Engine::<()>::builder()
        .limits(Limits {
            max_heap_objects: 1,
            ..Limits::default()
        })
        .build()
        .unwrap();
    let source = "fn make()->fn()->i32 {|| 1} fn apply(f:fn()->i32)->i32 {f()} fn ignore(f:fn()->i32)->i32 {42}";
    let module = engine.compile_source("test", "test.hk", source).unwrap();
    let mut instance = engine.prepare("test", module).unwrap();
    let make = instance.calls().function("make").unwrap();
    let ignore = instance.calls().function("ignore").unwrap();
    let apply = instance.calls().function("apply").unwrap();
    let old = instance
        .with_snapshot(|mut snapshot| snapshot.invoke(&mut (), &make, vec![]))
        .unwrap();
    let live = instance.calls().invoke(&mut (), &make, vec![]).unwrap();
    assert_ne!(old, live);
    let result = instance
        .calls()
        .invoke(&mut (), &ignore, vec![old.clone()])
        .unwrap();
    assert_eq!(result, husk::HostValue::Int(42));
    assert!(instance.calls().invoke(&mut (), &apply, vec![old]).is_err());
}

#[test]
fn retained_function_root_limit_is_enforced() {
    let limits = Limits {
        max_callback_roots: 1,
        ..Limits::default()
    };
    let engine = Engine::<()>::builder().limits(limits).build().unwrap();
    let compiled = engine
        .compile_source(
            "roots",
            "scripts/roots.hk",
            "fn make(value: i32) -> fn() -> i32 { || value }",
        )
        .unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    let first = instance
        .capture_function("make", &[OwnedValue::I32(1)])
        .unwrap();
    let error = instance
        .capture_function("make", &[OwnedValue::I32(2)])
        .unwrap_err()
        .to_string();
    assert!(error.contains("function root limit exceeded"), "{error}");
    assert!(instance.release_function(first).unwrap());
}

#[test]
fn repl_preserves_items_locals_and_native_module_state() {
    let engine = Engine::builder()
        .register_module(sample_module())
        .unwrap()
        .build()
        .unwrap();
    let mut repl = engine.repl(AppState::default()).unwrap();

    assert_eq!(
        repl.submit("fn add_one(value: i32) -> i32 {").unwrap(),
        ReplOutcome::Incomplete
    );
    assert_eq!(
        repl.submit("fn add_one(value: i32) -> i32 { value + 1 }")
            .unwrap(),
        ReplOutcome::Defined
    );
    assert_eq!(
        repl.submit("let mut value = sample::add(20, 20);").unwrap(),
        ReplOutcome::Value(OwnedValue::Unit)
    );
    assert_eq!(repl.data().calls, 1);
    assert_eq!(
        repl.submit("value = add_one(value)").unwrap(),
        ReplOutcome::Value(OwnedValue::I64(41))
    );
    assert_eq!(
        repl.submit("value + 1").unwrap(),
        ReplOutcome::Value(OwnedValue::I64(42))
    );
}

#[test]
fn sibling_blocks_can_run_with_one_uncaptured_local_cell() {
    for profile in [
        husk::SemanticProfile::Native,
        husk::SemanticProfile::LegacyJavaScript,
    ] {
        let engine = Engine::<()>::builder()
            .semantic_profile(profile)
            .limits(Limits {
                max_heap_objects: 1,
                ..Limits::default()
            })
            .build()
            .unwrap();
        let source = "fn run() -> i32 { if true { let x = 1; } if true { let x = 2; } 7 }";
        let compiled = engine
            .compile_source("scopes", "scopes.hk", source)
            .unwrap();
        let mut instance = engine.instantiate(compiled, ()).unwrap();
        assert_eq!(instance.call("run", &[]).unwrap(), OwnedValue::I64(7));
        let mut session = engine.repl(()).unwrap();
        for _ in 0..4 {
            session.submit("if true { let x = 1; }").unwrap();
        }
    }
}

#[test]
fn repl_keeps_escaped_cells_reachable_through_their_closures() {
    let engine = Engine::<()>::builder()
        .limits(Limits {
            max_heap_objects: 6,
            ..Limits::default()
        })
        .build()
        .unwrap();
    let mut session = engine.repl(()).unwrap();
    session
        .submit("let saved = if true { let x = 1; || x } else { || 0 };")
        .unwrap();
    for _ in 0..4 {
        session
            .submit("if true { let x = 2; let read = || x; read(); }")
            .unwrap();
        assert_eq!(
            session.submit("saved()").unwrap(),
            ReplOutcome::Value(OwnedValue::I64(1))
        );
    }
}

#[test]
fn repl_collects_unreachable_closures_between_submissions() {
    let limits = Limits {
        max_heap_objects: 2,
        ..Limits::default()
    };
    let engine = Engine::<()>::builder().limits(limits).build().unwrap();
    let mut session = engine.repl(()).unwrap();
    session.submit("fn temp()->i32 { let f=||1; f() }").unwrap();
    for _ in 0..4 {
        assert_eq!(
            session.submit("temp()").unwrap(),
            ReplOutcome::Value(OwnedValue::I64(1))
        );
    }
}

#[test]
fn repl_closures_keep_stable_function_targets_after_new_definitions() {
    let engine = Engine::<()>::builder().build().unwrap();
    let mut repl = engine.repl(()).unwrap();

    assert_eq!(
        repl.submit("fn zed() -> i32 { 41 }").unwrap(),
        ReplOutcome::Defined
    );
    assert_eq!(
        repl.submit("let callback = || zed() + 1;").unwrap(),
        ReplOutcome::Value(OwnedValue::Unit)
    );
    assert_eq!(
        repl.submit("fn alpha() -> i32 { 0 }").unwrap(),
        ReplOutcome::Defined
    );
    assert_eq!(
        repl.submit("callback()").unwrap(),
        ReplOutcome::Value(OwnedValue::I64(42))
    );
}

#[test]
fn repl_does_not_commit_failed_script_state() {
    let engine = Engine::<()>::builder().build().unwrap();
    let mut repl = engine.repl(()).unwrap();

    repl.submit("let mut value = 7;").unwrap();
    let error = repl.submit("value = value / 0").unwrap_err().to_string();
    assert!(error.contains("division by zero"), "{error}");
    assert_eq!(
        repl.submit("value").unwrap(),
        ReplOutcome::Value(OwnedValue::I64(7))
    );
}
