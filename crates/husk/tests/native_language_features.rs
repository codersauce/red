use husk::{Engine, OwnedValue};

fn instance(source: &str) -> husk::Instance<()> {
    let engine = Engine::<()>::builder().build().unwrap();
    let compiled = engine
        .compile_source("features", "features.hk", source)
        .unwrap();
    engine.instantiate(compiled, ()).unwrap()
}

#[test]
fn executes_ranges_checked_casts_and_formatting_through_hir() {
    let mut instance = instance(
        r#"
            fn range_total() -> i32 {
                let total = 0;
                for value in 1..=4 {
                    total += value;
                }
                total
            }

            fn cast_value() -> i32 {
                let wide = 42 as i64;
                wide as i32
            }

            fn render() -> String {
                let answer = 42;
                format("answer={answer:04x}")
            }
        "#,
    );

    assert_eq!(
        instance.call("range_total", &[]).unwrap(),
        OwnedValue::I64(10)
    );
    assert_eq!(
        instance.call("cast_value", &[]).unwrap(),
        OwnedValue::I64(42)
    );
    assert_eq!(
        instance.call("render", &[]).unwrap(),
        OwnedValue::String("answer=002a".to_string())
    );
}

#[test]
fn native_integer_operations_keep_their_resolved_width_and_precision() {
    let mut vm = instance(
        r#"
        fn subtract(a:i64,b:i64)->i64 {a-b}
        fn add(a:i64,b:i64)->i64 {a+b}
        fn greater(a:i64,b:i64)->bool {a>b}
        fn rem(a:i64,b:i64)->i64 {a%b}
        fn accumulate(a:i64,b:i64)->i64 {let mut v=a; v+=b; v}
        fn narrow(a:i32)->i32 {(a+0)+1}
        fn narrow_div(a:i32,b:i32)->i32 {a/b}
        fn narrow_product(a:i32)->i32 {a*2}
    "#,
    );
    let large = 1i64 << 53;
    let pair = [OwnedValue::I64(large + 1), OwnedValue::I64(large)];
    assert_eq!(vm.call("subtract", &pair).unwrap(), OwnedValue::I64(1));
    assert_eq!(vm.call("greater", &pair).unwrap(), OwnedValue::Bool(true));
    assert_eq!(
        vm.call("rem", &[OwnedValue::I64(large + 1), OwnedValue::I64(2)])
            .unwrap(),
        OwnedValue::I64(1)
    );
    assert_eq!(
        vm.call("accumulate", &[OwnedValue::I64(large), OwnedValue::I64(1)])
            .unwrap(),
        OwnedValue::I64(large + 1)
    );
    for (name, args, message) in [
        (
            "add",
            vec![OwnedValue::I64(i64::MAX), OwnedValue::I64(1)],
            "overflow",
        ),
        ("narrow", vec![OwnedValue::I32(i32::MAX)], "overflow"),
        (
            "narrow_product",
            vec![OwnedValue::I32(i32::MAX)],
            "overflow",
        ),
        (
            "narrow_div",
            vec![OwnedValue::I32(i32::MIN), OwnedValue::I32(-1)],
            "division overflow",
        ),
        (
            "rem",
            vec![OwnedValue::I64(1), OwnedValue::I64(0)],
            "remainder by zero",
        ),
    ] {
        let error = vm.call(name, &args).unwrap_err().to_string();
        assert!(
            error.contains(message) && error.contains("features.hk"),
            "{error}"
        );
    }
}

#[test]
fn an_inherited_body_uses_each_implementations_numeric_types() {
    let mut vm = instance(
        r#"
        trait Twice {
            fn twice(&self) -> String { format("{}", self.value + self.value) }
        }
        struct Narrow { value:i32 }
        struct Wide { value:i64 }
        impl Twice for Narrow {}
        impl Twice for Wide {}
        fn narrow(value:i32)->String {let n=Narrow{value:value}; n.twice()}
        fn wide(value:i64)->String {let n=Wide{value:value}; n.twice()}
    "#,
    );
    let max = i64::from(i32::MAX);
    assert_eq!(
        vm.call("wide", &[OwnedValue::I64(max)]).unwrap(),
        OwnedValue::String((max * 2).to_string())
    );
    let error = vm
        .call("narrow", &[OwnedValue::I32(i32::MAX)])
        .unwrap_err()
        .to_string();
    assert!(error.contains("addition overflow"), "{error}");
}

#[test]
fn signed_limits_and_primitive_conversions_match_native_typechecking() {
    let mut vm = instance(
        r#"
        fn minimum() -> i64 { -9223372036854775808 }
        fn narrow() -> i32 { -2147483648 }
        fn negate(a:i64) -> i64 { -a }
        fn negate_small(a:i32)->i32 { -a }
        fn wide(a:i64)->i64 { a + (1 as i64) }
        fn truth()->i64 { true as i64 }
        fn float() -> f64 { -1.5 + (true as f64) }
    "#,
    );
    assert_eq!(vm.call("minimum", &[]).unwrap(), OwnedValue::I64(i64::MIN));
    assert_eq!(
        vm.call("narrow", &[]).unwrap(),
        OwnedValue::I64(i64::from(i32::MIN))
    );
    assert_eq!(
        vm.call("wide", &[OwnedValue::I64(i64::from(i32::MAX))])
            .unwrap(),
        OwnedValue::I64(1 << 31)
    );
    assert_eq!(vm.call("truth", &[]).unwrap(), OwnedValue::I64(1));
    assert_eq!(vm.call("float", &[]).unwrap(), OwnedValue::F64(-0.5));
    for (name, value) in [
        ("negate", OwnedValue::I64(i64::MIN)),
        ("negate_small", OwnedValue::I32(i32::MIN)),
    ] {
        assert!(
            vm.call(name, &[value])
                .unwrap_err()
                .to_string()
                .contains("negation overflow")
        );
    }
    let engine = Engine::<()>::builder().build().unwrap();
    for invalid in ["9223372036854775808", "-9223372036854775809"] {
        let source = format!("fn bad() -> i64 {{ {invalid} }}");
        let error = engine
            .compile_source("numbers", "numbers.hk", &source)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("outside the i64 range") && error.contains("numbers.hk"),
            "{error}"
        );
    }
}

#[test]
fn legacy_integer_conversion_preserves_the_historical_numeric_profile() {
    let engine = Engine::<()>::builder()
        .semantic_profile(husk::SemanticProfile::LegacyJavaScript)
        .build()
        .unwrap();
    let compiled = engine
        .compile_source(
            "features",
            "features.hk",
            "fn subtract(a:i64,b:i64)->i64 {a-b}",
        )
        .unwrap();
    let mut vm = engine.instantiate(compiled, ()).unwrap();
    let large = 1i64 << 53;
    let pair = [OwnedValue::I64(large + 1), OwnedValue::I64(large)];
    assert_eq!(vm.call("subtract", &pair).unwrap(), OwnedValue::I64(0));
}

#[test]
fn named_captures_do_not_consume_implicit_format_arguments() {
    let mut instance = instance(
        r#"
        fn render(wide: i64) -> String {
            let label = "value";
            print("{label} {:x}", 42);
            println("{label} {:x}", 42);
            format("{label} {:x} {label} {:b} {:x}", 42, 3, wide)
        }
    "#,
    );
    assert_eq!(
        instance
            .call("render", &[OwnedValue::I64(1_i64 << 40)])
            .unwrap(),
        OwnedValue::String("value 2a value 11 10000000000".into())
    );
}

#[test]
fn captures_cannot_hide_missing_or_mistyped_format_arguments() {
    let engine = Engine::<()>::builder().build().unwrap();
    for (call, problem) in [
        (
            r#"format("{number} {:x}", "text")"#,
            "requires numeric type",
        ),
        (r#"format("{number} {} {}")"#, "out of range"),
    ] {
        let source = format!("fn render() -> String {{ let number = 42; {call} }}");
        let error = engine
            .compile_source("features", "features.hk", &source)
            .err()
            .unwrap();
        assert!(error.to_string().contains(problem), "{error}");
    }
}

#[test]
fn ranges_are_nominal_and_slices_support_open_unicode_bounds() {
    let mut instance = instance(
        r#"
            fn slices() -> ([i32], [i32], String) {
                let values = [0, 1, 2, 3, 4];
                (values[..2], values[2..], "aé🦀z"[1..=2])
            }

            fn range_value() -> Range<i32> {
                1..=3
            }

            fn range_methods() -> (bool, bool, bool) {
                (
                    (1..=3).contains(3),
                    (3..3).is_empty(),
                    (3..=3).is_empty(),
                )
            }
        "#,
    );

    assert_eq!(
        instance.call("slices", &[]).unwrap(),
        OwnedValue::Tuple(vec![
            OwnedValue::List(vec![OwnedValue::I64(0), OwnedValue::I64(1)]),
            OwnedValue::List(vec![
                OwnedValue::I64(2),
                OwnedValue::I64(3),
                OwnedValue::I64(4),
            ]),
            OwnedValue::String("é🦀".to_string()),
        ])
    );
    assert_eq!(
        instance.call("range_value", &[]).unwrap(),
        OwnedValue::Range {
            start: 1,
            end: 3,
            inclusive: true,
        }
    );
    assert_eq!(
        instance.call("range_methods", &[]).unwrap(),
        OwnedValue::Tuple(vec![
            OwnedValue::Bool(true),
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
        ])
    );
}

#[test]
fn question_mark_propagates_result_and_option_variants() {
    let mut instance = instance(
        r#"
            fn add_one(value: Result<i32, String>) -> Result<i32, String> {
                let value = value?;
                Ok(value + 1)
            }

            fn present(value: Option<i32>) -> Option<i32> {
                let value = value?;
                Some(value + 1)
            }
        "#,
    );

    let ok = OwnedValue::Variant {
        type_name: "Result".to_string(),
        case: "Ok".to_string(),
        fields: vec![OwnedValue::I32(41)],
    };
    assert_eq!(
        instance.call("add_one", &[ok]).unwrap(),
        OwnedValue::Variant {
            type_name: "Result".to_string(),
            case: "Ok".to_string(),
            fields: vec![OwnedValue::I64(42)],
        }
    );

    let error = OwnedValue::Variant {
        type_name: "Result".to_string(),
        case: "Err".to_string(),
        fields: vec![OwnedValue::String("stop".to_string())],
    };
    assert_eq!(
        instance
            .call("add_one", std::slice::from_ref(&error))
            .unwrap(),
        error
    );

    let none = OwnedValue::Variant {
        type_name: "Option".to_string(),
        case: "None".to_string(),
        fields: Vec::new(),
    };
    assert_eq!(
        instance
            .call("present", std::slice::from_ref(&none))
            .unwrap(),
        none
    );
}

#[test]
fn checked_casts_reject_fractional_or_out_of_range_values() {
    let mut instance = instance("fn fail() -> i32 { 3.5 as i32 }");
    let error = instance.call("fail", &[]).unwrap_err().to_string();

    assert!(error.contains("not a finite whole number"), "{error}");
    assert!(error.contains("features.hk:1:"), "{error}");
}

#[test]
fn nominal_structs_tuples_enums_and_patterns_keep_their_identity() {
    let mut instance = instance(
        r#"
            struct Point {
                x: i32,
                y: i32,
            }

            enum Message {
                Quit,
                Number(i32),
                Named { value: i32 },
            }

            fn point() -> Point {
                Point { x: 19, y: 23 }
            }

            fn tuple() -> (i32, String) {
                (42, "answer")
            }

            fn make_number() -> Message {
                Message::Number(42)
            }

            fn classify(message: Message) -> i32 {
                match message {
                    Message::Quit => 0,
                    Message::Number(value) => value,
                    Message::Named { value } => value,
                }
            }

            fn option_or_zero(value: Option<i32>) -> i32 {
                if let Some(value) = value {
                    value
                } else {
                    0
                }
            }

            fn option_or_one(value: Option<i32>) -> i32 {
                let Some(value) = value else {
                    return 1;
                };
                value
            }
        "#,
    );

    assert_eq!(
        instance.call("point", &[]).unwrap(),
        OwnedValue::Struct {
            type_name: "Point".to_string(),
            fields: std::collections::BTreeMap::from([
                ("x".to_string(), OwnedValue::I64(19)),
                ("y".to_string(), OwnedValue::I64(23)),
            ]),
        }
    );
    assert_eq!(
        instance.call("tuple", &[]).unwrap(),
        OwnedValue::Tuple(vec![
            OwnedValue::I64(42),
            OwnedValue::String("answer".to_string()),
        ])
    );
    assert_eq!(
        instance.call("make_number", &[]).unwrap(),
        OwnedValue::Variant {
            type_name: "Message".to_string(),
            case: "Number".to_string(),
            fields: vec![OwnedValue::I64(42)],
        }
    );

    let named = OwnedValue::Variant {
        type_name: "Message".to_string(),
        case: "Named".to_string(),
        fields: vec![OwnedValue::Record(std::collections::BTreeMap::from([(
            "value".to_string(),
            OwnedValue::I32(9),
        )]))],
    };
    assert_eq!(
        instance.call("classify", &[named]).unwrap(),
        OwnedValue::I64(9)
    );

    let none = OwnedValue::Variant {
        type_name: "Option".to_string(),
        case: "None".to_string(),
        fields: Vec::new(),
    };
    assert_eq!(
        instance
            .call("option_or_zero", std::slice::from_ref(&none))
            .unwrap(),
        OwnedValue::I64(0)
    );
    assert_eq!(
        instance.call("option_or_one", &[none]).unwrap(),
        OwnedValue::I64(1)
    );
}

#[test]
fn inherent_methods_and_associated_functions_dispatch_to_lowered_hir() {
    let mut instance = instance(
        r#"
            struct Point {
                x: i32,
                y: i32,
            }

            impl Point {
                fn origin() -> Point {
                    Point { x: 0, y: 0 }
                }

                fn sum(&self) -> i32 {
                    self.x + self.y
                }

                fn shifted(self, amount: i32) -> Point {
                    Point {
                        x: self.x + amount,
                        y: self.y + amount,
                    }
                }

                fn translate(&mut self, amount: i32) {
                    self.x += amount;
                    self.y += amount;
                }
            }

            fn method_sum() -> i32 {
                Point { x: 19, y: 23 }.sum()
            }

            fn associated_sum() -> i32 {
                Point::origin().shifted(21).sum()
            }

            fn mutable_sum() -> i32 {
                let mut point = Point { x: 19, y: 21 };
                point.translate(1);
                point.sum()
            }
        "#,
    );

    assert_eq!(
        instance.call("method_sum", &[]).unwrap(),
        OwnedValue::I64(42)
    );
    assert_eq!(
        instance.call("associated_sum", &[]).unwrap(),
        OwnedValue::I64(42)
    );
    assert_eq!(
        instance.call("mutable_sum", &[]).unwrap(),
        OwnedValue::I64(42)
    );
}

#[test]
fn mutable_array_methods_update_the_receiver_cell() {
    let mut instance = instance(
        r#"
            fn mutate() -> (i32, String) {
                let mut values = [3, 1, 2];
                values.push(4);
                values.sort();
                let last = values.pop().unwrap_or(0);
                values.reverse();
                (last, values.join(","))
            }

            fn higher_order() -> (String, i32, bool, i32, i32) {
                let values = [1, 2, 3, 4];
                let rendered = values
                    .map(|value| value * 2)
                    .filter(|value| value > 4)
                    .join(",");
                let sum = values.reduce(|left, right| left + right);
                let has_three = values.some(|value| value == 3);
                let index = values.findLastIndex(|value| value % 2 == 0);
                let total = 0;
                values.forEach(|value| {
                    total += value;
                });
                (rendered, sum, has_three, index, total)
            }
        "#,
    );

    assert_eq!(
        instance.call("mutate", &[]).unwrap(),
        OwnedValue::Tuple(vec![
            OwnedValue::I64(4),
            OwnedValue::String("3,2,1".to_string()),
        ])
    );
    assert_eq!(
        instance.call("higher_order", &[]).unwrap(),
        OwnedValue::Tuple(vec![
            OwnedValue::String("6,8".to_string()),
            OwnedValue::I64(10),
            OwnedValue::Bool(true),
            OwnedValue::I64(3),
            OwnedValue::I64(10),
        ])
    );
}

#[test]
fn else_if_let_binding_is_local_to_the_closure() {
    let mut vm = instance(
        r#"
        fn pick(input: Option<i32>) -> i32 {
            let get = || -> i32 {
                if false { return 0; } else if let Some(n) = input { return n; }
                0
            };
            get()
        }
        fn run() -> i32 { pick(Some(42)) }
    "#,
    );
    assert_eq!(vm.call("run", &[]).unwrap(), OwnedValue::I64(42));
}

#[test]
fn unchecked_if_let_shadow_does_not_mask_an_outer_capture() {
    let engine = Engine::<()>::builder()
        .semantic_profile(husk::SemanticProfile::LegacyJavaScript)
        .typecheck(false)
        .build()
        .unwrap();
    let source = r#"
        fn pick(n: i32, input: Option<i32>) -> i32 {
            let get = || -> i32 {
                if true { return n; } else if let Some(n) = input { return n; }
                0
            };
            get()
        }
        fn run() -> i32 { pick(7, Some(42)) }
    "#;
    let compiled = engine
        .compile_source("features", "features.hk", source)
        .unwrap();
    let mut vm = engine.instantiate(compiled, ()).unwrap();
    assert_eq!(vm.call("run", &[]).unwrap(), OwnedValue::I64(7));
}

#[test]
fn an_arm_local_does_not_turn_a_global_function_into_a_capture() {
    for checked in [false, true] {
        let engine = Engine::<()>::builder()
            .semantic_profile(husk::SemanticProfile::LegacyJavaScript)
            .typecheck(checked)
            .build()
            .unwrap();
        let source = r#"
            fn next() -> i32 { 7 }
            fn pick(input: Option<i32>) -> i32 {
                let get = || -> i32 {
                    if let Some(next) = input { return next; }
                    next()
                };
                get()
            }
            fn run() -> i32 { pick(None) }
        "#;
        let compiled = engine
            .compile_source("features", "features.hk", source)
            .unwrap();
        let mut vm = engine.instantiate(compiled, ()).unwrap();
        assert_eq!(vm.call("run", &[]).unwrap(), OwnedValue::I64(7));
    }
}

#[test]
fn a_closure_local_cannot_overwrite_its_outer_capture() {
    let engine = Engine::<()>::builder().typecheck(false).build().unwrap();
    let source = r#"
        fn run() -> i32 {
            let x = 7;
            let change = || { let before = x; let x = 42; before };
            change() + x
        }
    "#;
    let compiled = engine
        .compile_source("features", "features.hk", source)
        .unwrap();
    let mut vm = engine.instantiate(compiled, ()).unwrap();
    assert_eq!(vm.call("run", &[]).unwrap(), OwnedValue::I64(14));
}

#[test]
fn unchecked_recursive_closure_captures_its_reserved_cell() {
    let engine = Engine::<()>::builder()
        .semantic_profile(husk::SemanticProfile::LegacyJavaScript)
        .typecheck(false)
        .build()
        .unwrap();
    let source = r#"
        fn run() -> i32 {
            let sum = |n: i32| -> i32 {
                if n <= 0 { return 0; }
                sum(n-1) + n
            };
            sum(3)
        }

        fn repeated() -> i32 {
            let mut result = 0;
            for i in 1..=2 {
                if true {
                    let x = if i == 1 { 42 } else { let previous = || x; previous() };
                    result = x;
                }
            }
            result
        }
    "#;
    let compiled = engine
        .compile_source("features", "features.hk", source)
        .unwrap();
    let mut vm = engine.instantiate(compiled, ()).unwrap();
    assert_eq!(vm.call("run", &[]).unwrap(), OwnedValue::I64(6));
    assert_eq!(vm.call("repeated", &[]).unwrap(), OwnedValue::I64(42));
}

#[test]
fn escaped_closures_share_cells_by_declaration_in_both_profiles() {
    use husk::{Limits, SemanticProfile};

    let source = r#"
        fn siblings() -> (i32, i32) {
            let first = if true { let x = 1; || x } else { || 0 };
            let second = if true { let x = 2; || x } else { || 0 };
            (first(), second())
        }

        fn shared() -> (i32, i32) {
            let mut x = 1;
            let read = || x;
            let write = || { x = 2; };
            let before = read();
            write();
            (before, read())
        }

        fn repeated() -> i32 {
            let mut read = || 0;
            for i in 1..=2 {
                if true { let x = i; if i == 1 { read = || x; } }
                if true { let x = 9; }
            }
            read()
        }
    "#;
    let expected = OwnedValue::Tuple(vec![OwnedValue::I64(1), OwnedValue::I64(2)]);
    for profile in [SemanticProfile::Native, SemanticProfile::LegacyJavaScript] {
        for checked in [true, false] {
            let engine = Engine::<()>::builder()
                .semantic_profile(profile)
                .typecheck(checked)
                .limits(Limits {
                    max_heap_objects: 6,
                    ..Limits::default()
                })
                .build()
                .unwrap();
            let compiled = engine
                .compile_source("captures", "captures.hk", source)
                .unwrap();
            let mut instance = engine.instantiate(compiled, ()).unwrap();
            for function in ["siblings", "shared"] {
                assert_eq!(
                    instance.call(function, &[]).unwrap(),
                    expected,
                    "{profile:?} {function}, checked={checked}"
                );
            }
            assert_eq!(
                instance.call("repeated", &[]).unwrap(),
                OwnedValue::I64(2),
                "{profile:?}, checked={checked}"
            );
        }
    }
}

#[test]
fn closures_capture_shared_cells_and_nest() {
    let mut instance = instance(
        r#"
            fn shared_capture() -> i32 {
                let total = 0;
                let add = |amount: i32| {
                    total += amount;
                    total
                };
                let read = || total;
                add(2);
                add(3);
                read()
            }

            fn nested_capture() -> i32 {
                let offset = 2;
                let factory = |base: i32| |value: i32| base + offset + value;
                factory(30)(10)
            }

            fn make_adder(base: i32) -> fn(i32) -> i32 {
                |value: i32| base + value
            }
        "#,
    );

    assert_eq!(
        instance.call("shared_capture", &[]).unwrap(),
        OwnedValue::I64(5)
    );
    assert_eq!(
        instance.call("nested_capture", &[]).unwrap(),
        OwnedValue::I64(42)
    );

    let handle = instance
        .capture_function("make_adder", &[OwnedValue::I32(40)])
        .unwrap();
    assert_eq!(handle.instance_generation(), instance.generation());
    assert_eq!(
        instance
            .invoke_function(handle, &[OwnedValue::I32(2)])
            .unwrap(),
        OwnedValue::I64(42)
    );
    assert!(instance.release_function(handle).unwrap());
    assert!(!instance.release_function(handle).unwrap());
    let error = instance
        .invoke_function(handle, &[OwnedValue::I32(2)])
        .unwrap_err()
        .to_string();
    assert!(error.contains("released"), "{error}");
}

#[test]
fn generic_functions_and_trait_impl_methods_use_static_source_types() {
    let mut instance = instance(
        r#"
            trait Describe {
                fn describe(&self) -> String;
            }

            trait Kind {
                fn kind(&self) -> String {
                    "number"
                }
            }

            struct Number {
                value: i32,
            }

            impl Describe for Number {
                fn describe(&self) -> String {
                    format("number={}", self.value)
                }
            }

            impl Kind for Number {}

            fn identity<T>(value: T) -> T {
                value
            }

            fn render() -> String {
                let number = identity(Number { value: identity(42) });
                format("{}:{}", number.kind(), number.describe())
            }
        "#,
    );

    assert_eq!(
        instance.call("render", &[]).unwrap(),
        OwnedValue::String("number:number=42".to_string())
    );
}
