use std::{fs, path::Path};

use husk::{Engine, NativeModule, OwnedValue, PackageLimits, ResolvedPackage};
use tempfile::TempDir;

fn write_package(main: &str, modules: &[(&str, &str)]) -> TempDir {
    let directory = TempDir::new().unwrap();
    let source = directory.path().join("src");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        directory.path().join("Husk.toml"),
        r#"
            schema_version = 1

            [package]
            name = "package-test"
            version = "0.1.0"
            entry = "src/main.hk"
        "#,
    )
    .unwrap();
    fs::write(source.join("main.hk"), main).unwrap();
    for (path, contents) in modules {
        let path = source.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    directory
}

fn resolve(directory: &Path) -> ResolvedPackage {
    ResolvedPackage::open(directory.join("Husk.toml"), PackageLimits::default()).unwrap()
}

#[test]
fn current_module_helpers_take_precedence_over_bare_root_names() {
    let dir = write_package(
        "mod util; struct N {} impl N { fn answer()->i32{10} } fn answer()->i32{1} fn main()->i32{util::util()}",
        &[(
            "util.hk",
            "struct N {} impl N { fn answer()->i32{20} } fn answer()->i32{2} pub fn util()->i32{answer()+N::answer()}",
        )],
    );
    let package = resolve(dir.path());
    for checked in [false, true] {
        let engine = Engine::<()>::builder().typecheck(checked).build().unwrap();
        let mut vm = engine
            .instantiate(engine.compile_package(&package).unwrap(), ())
            .unwrap();
        assert_eq!(vm.call("main", &[]).unwrap(), OwnedValue::I64(22));
    }
}

#[test]
fn a_singleton_tuple_preserves_its_shape_across_module_boundaries() {
    let directory = write_package(
        "mod util;fn main()->i32 { util::one().0 }",
        &[("util.hk", "pub fn one()->(i32,) { (42,) }")],
    );
    let package = resolve(directory.path());
    let engine = Engine::<()>::builder().build().unwrap();
    let compiled = engine.compile_package(&package).unwrap();
    let mut vm = engine.instantiate(compiled, ()).unwrap();
    assert_eq!(vm.call("main", &[]).unwrap(), OwnedValue::I64(42));
}

#[test]
fn conditional_declarations_select_the_same_executable_and_public_source_modules() {
    let directory = write_package(
        "#[cfg(test)] mod extra; mod util; fn main()->i32 { util::value() }",
        &[
            (
                "util.hk",
                "#[cfg(not(test))] pub fn value() -> i32 {1} #[cfg(test)] pub fn value() -> i32 {2}",
            ),
            ("extra.hk", "mod nested; pub fn parent() -> i32 {3}"),
            ("extra/nested.hk", "pub fn value() -> i32 {4}"),
        ],
    );
    let package = resolve(directory.path());
    for checked in [true, false] {
        for enables_test in [true, false] {
            let mut builder = Engine::<()>::builder().typecheck(checked);
            if enables_test {
                builder = builder.cfg_flag("test");
            }
            let engine = builder.build().unwrap();
            let compiled = engine.compile_package(&package).unwrap();
            let mut vm = engine.instantiate(compiled, ()).unwrap();
            assert_eq!(
                vm.call("main", &[]).unwrap(),
                OwnedValue::I64(if enables_test { 2 } else { 1 })
            );
            assert_eq!(vm.call("extra::nested::value", &[]).is_ok(), enables_test);
            let script = engine
                .compile_source("single", "single.hk", "#[cfg(test)] fn main()->i32{1}")
                .unwrap();
            assert_eq!(script.program().main_signature().is_some(), enables_test);
        }
    }
}

#[test]
fn unanchored_imports_prefer_registered_roots_and_anchors_select_children() {
    let directory = write_package(
        "mod util; mod shared;",
        &[
            ("shared.hk", "pub fn value() -> i32 { 10 }"),
            (
                "util.hk",
                r#"
                mod shared;
                mod nested;
                use shared::value;
                use self::shared::child;
                use nested::offset;
                pub fn total() -> i32 { value() + child() + offset() }
            "#,
            ),
            (
                "util/shared.hk",
                "pub fn value() -> i32 { 90 } pub fn child() -> i32 { 20 }",
            ),
            ("util/nested.hk", "pub fn offset() -> i32 { 3 }"),
        ],
    );
    let package = resolve(directory.path());
    for checked in [true, false] {
        let engine = Engine::<()>::builder().typecheck(checked).build().unwrap();
        let compiled = engine.compile_package(&package).unwrap();
        let mut vm = engine.instantiate(compiled, ()).unwrap();
        assert_eq!(vm.call("util::total", &[]).unwrap(), OwnedValue::I64(33));
    }
}

#[test]
fn package_compiles_once_and_dispatches_across_relative_and_absolute_modules() {
    let directory = write_package(
        r#"
            mod util;
            use crate::util::answer;

            fn main() -> i32 { answer() }
            fn direct() -> i32 { util::answer() }
            fn deep() -> i32 { crate::util::nested::value() }
        "#,
        &[
            (
                "util.hk",
                r#"
                    mod nested;
                    use nested::{value, offset};

                    pub fn imported() -> i32 { value() + offset() }
                    fn private_helper() -> i32 { 40 }
                    pub fn answer() -> i32 { private_helper() + 2 }
                    pub fn relative() -> i32 { nested::value() }
                "#,
            ),
            (
                "util/nested.hk",
                "pub fn value() -> i32 { 7 } pub fn offset() -> i32 { 8 }",
            ),
        ],
    );
    let package = resolve(directory.path());
    let engine = Engine::<()>::builder().build().unwrap();
    let compiled = engine.compile_package(&package).unwrap();

    assert_eq!(compiled.program().source_map().sources().len(), 3);
    assert_eq!(compiled.program().module_semantic_results().len(), 3);
    assert_eq!(compiled.program().source_modules().len(), 1);

    let mut instance = engine.instantiate(compiled, ()).unwrap();
    assert_eq!(instance.call("main", &[]).unwrap(), OwnedValue::I64(42));
    assert_eq!(instance.call("direct", &[]).unwrap(), OwnedValue::I64(42));
    assert_eq!(
        instance.call("util::imported", &[]).unwrap(),
        OwnedValue::I64(15)
    );
    assert_eq!(instance.call("deep", &[]).unwrap(), OwnedValue::I64(7));
    assert_eq!(
        instance.call("util::relative", &[]).unwrap(),
        OwnedValue::I64(7)
    );
}

#[test]
fn grouped_source_module_imports_resolve_and_dispatch_each_function() {
    let directory = write_package(
        "mod util;\nuse crate::util::{answer, offset};\nfn main() -> i32 { answer() + offset() }",
        &[(
            "util.hk",
            "pub fn answer() -> i32 { 40 }\npub fn offset() -> i32 { 2 }",
        )],
    );
    let package = resolve(directory.path());
    let engine = Engine::<()>::builder().build().unwrap();
    let compiled = engine.compile_package(&package).unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    assert_eq!(instance.call("main", &[]).unwrap(), OwnedValue::I64(42));
}

#[test]
fn private_functions_do_not_cross_source_module_boundaries() {
    let directory = write_package(
        "mod util;\nfn main() -> i32 { util::secret() }",
        &[(
            "util.hk",
            "fn secret() -> i32 { 42 }\npub fn visible() -> i32 { secret() }",
        )],
    );
    let package = resolve(directory.path());
    let engine = Engine::<()>::builder().build().unwrap();
    let error = engine.compile_package(&package).unwrap_err().to_string();

    assert!(error.contains("HUSK-T0001"), "{error}");
    assert!(error.contains("unknown"), "{error}");
    assert!(error.contains("main.hk:2:"), "{error}");
}

#[test]
fn runtime_diagnostics_point_to_the_failing_source_module() {
    let directory = write_package(
        "mod util;\nfn main() -> i32 { util::explode() }",
        &[("util.hk", "pub fn explode() -> i32 {\n    1 / 0\n}")],
    );
    let package = resolve(directory.path());
    let engine = Engine::<()>::builder().typecheck(false).build().unwrap();
    let compiled = engine.compile_package(&package).unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();
    let error = instance.call("main", &[]).unwrap_err().to_string();

    assert!(error.contains("integer division by zero"), "{error}");
    assert!(error.contains("util.hk:2:"), "{error}");
}

#[test]
fn source_and_registered_module_roots_cannot_conflict() {
    let directory = write_package(
        "mod util;\nfn main() -> i32 { util::answer() }",
        &[("util.hk", "pub fn answer() -> i32 { 42 }")],
    );
    let package = resolve(directory.path());
    let util = NativeModule::<()>::builder("util").build().unwrap();
    let engine = Engine::builder()
        .register_module(util)
        .unwrap()
        .build()
        .unwrap();
    let error = engine.compile_package(&package).unwrap_err().to_string();

    assert!(
        error.contains("conflicts with a registered external module"),
        "{error}"
    );
}

#[test]
fn public_struct_signatures_and_fields_cross_a_module_boundary() {
    let directory = write_package(
        "mod util;\nfn main() -> i32 {\n    let point = util::point();\n    point.x + point.y\n}",
        &[(
            "util.hk",
            r#"
                pub struct Point {
                    x: i32,
                    y: i32,
                }

                pub fn point() -> Point {
                    Point { x: 19, y: 23 }
                }
            "#,
        )],
    );
    let package = resolve(directory.path());
    let engine = Engine::<()>::builder().build().unwrap();
    let compiled = engine.compile_package(&package).unwrap();
    let mut instance = engine.instantiate(compiled, ()).unwrap();

    assert_eq!(instance.call("main", &[]).unwrap(), OwnedValue::I64(42));
}
