use red_filetype::{Detector, Dialect, Input, LocalFiles, Options, Origin, Rule};
use std::fs;

fn options(rules: Vec<Rule>) -> Options {
    Options {
        rules,
        ..Options::default()
    }
}

fn rule(filetype: &str, pattern: &str, priority: i32) -> Rule {
    Rule {
        filetype: filetype.into(),
        pattern: pattern.into(),
        priority,
        contents: None,
        callback: None,
        fallback_only: false,
    }
}

#[test]
fn precedence_and_environment_keep_the_original_path() {
    let mut detector = Detector::default();
    detector.environment.cwd = "/home/dev".into();
    detector.environment.home = Some("/home/dev".into());
    detector.environment.xdg_config_home = Some("/home/a+b[0]/prefs".into());
    detector.names.replace("general", ["config".into()]);
    detector
        .names
        .replace("project", ["/home/dev/one/config".into()]);
    let detect = |name| detector.detect(Some(name), "#!/bin/bash").filetype.unwrap();
    assert_eq!(detect("one/config"), "project");
    assert_eq!(detect("~/one/config"), "project");
    assert_eq!(detect("two/config"), "general");
    assert_eq!(detect(r"C:\project\src.C"), "cpp");
    assert_eq!(detect("messages.ts"), "typescript");
    assert_eq!(detect("/home/a+b[0]/prefs/git/ignore"), "gitignore");
    assert_eq!(detect("/home/aaab0/prefs/git/ignore"), "sh");
    assert_eq!(detect("src.c.bak.old~~~~"), "c");
    assert_eq!(detect("configure.in"), "config");
}

#[test]
fn user_patterns_can_decline_and_yield_to_more_specific_associations() {
    let mut weak = rule("local", ".*", 0);
    weak.fallback_only = true;
    weak.contents = Some("^# local".into());
    let mut conditional = rule("template", ".*/templates/.*", 30);
    conditional.contents = Some("(?m)^<%".into());
    let d = Detector::new(&options(vec![
        rule("low", "item[.]rs", -1),
        rule("other", "item[.]html", 1),
        conditional,
        weak,
    ]))
    .unwrap();
    let detect = |name, text| d.detect(Some(name), text).filetype.unwrap();
    assert_eq!(
        detect("templates/item.html", "title\n<% marker"),
        "template"
    );
    assert_eq!(detect("templates/item.html", "other"), "other");
    assert_eq!(detect("item.rs", "# local"), "rust");
    assert_eq!(detect("item.unknown", "# local"), "local");
    assert_eq!(detect("item.unknown", "# other"), "conf");
    assert!(Detector::new(&options(vec![rule("name", "[", 0)])).is_err());
    assert!(Detector::new(&options(vec![rule("../invalid", ".*", 0)])).is_err());
}

#[test]
fn only_literal_modeline_hints_affect_the_type_or_syntax() {
    let d = Detector::default();
    for (line, expected) in [
        ("# vim: set ft=python:", "python"),
        ("# Vim: set filetype=sh:", "sh"),
        ("// vi:noet:filetype=conf:", "conf"),
        ("# vim>700: se ft=help:", "help"),
        (" vim<802: ft=typescript.glimmer", "typescript.glimmer"),
        ("vim=801: syn=python:ft=rust", "rust"),
        ("vim>801: ft=lua", "rust"),
        ("ex: ft=sh", "rust"),
        (" xex: ft=sh", "rust"),
        (" ex: ft=sh", "sh"),
        ("prefixvim: ft=sh", "rust"),
        ("vim: ft=../../lua", "rust"),
        ("vim: set ft=python", "rust"),
        ("vim: set ft=python|echo:", "rust"),
        ("vim99999999999999999999999: ft=lua", "rust"),
        ("vim:nomodeline\nvim:ft=python", "rust"),
    ] {
        assert_eq!(
            d.detect(Some("main.rs"), line).filetype.as_deref(),
            Some(expected),
            "{line}"
        );
    }
    let text = format!("{}\n// vim: set syn=python:\n", "f\n".repeat(4000));
    let syntax = d.detect(Some("main.rs"), &text);
    assert_eq!(syntax.filetype.as_deref(), Some("rust"));
    assert_eq!(syntax.syntax_name(), Some("python"));
    let text = format!("{}// vim: set ft=lua:\n{}", "\n".repeat(5), "\n".repeat(5));
    assert_eq!(
        d.detect(Some("x.rs"), &text).filetype.as_deref(),
        Some("rust")
    );
    let d = Detector::new(&Options {
        modelines: 0,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        d.detect(Some("x.rs"), "vim:ft=lua").filetype.as_deref(),
        Some("rust")
    );
    assert_eq!(
        d.detect(Some("doc/guide.txt"), "vim:ft=help").origin,
        Origin::Pattern
    );
}

#[test]
fn partial_text_does_not_supply_a_fake_last_line() {
    let d = Detector::default();
    let text = "body\n\n\n\n\n\n\nvim:ft=help";
    let detected = d.resolve(Some("doc/guide.txt"), text.into(), Input::Prefix);
    assert_eq!(detected.filetype.as_deref(), Some("text"));
    assert_eq!(
        d.detect(Some("doc/guide.txt"), text).filetype.as_deref(),
        Some("help")
    );
    assert_eq!(
        d.resolve(Some("file"), "# a hunk".into(), Input::Name)
            .filetype,
        None
    );
    assert_eq!(
        d.resolve(None, "#!/usr/bin/env bash".into(), Input::Complete)
            .dialect,
        Dialect::Shell("bash")
    );
}

#[test]
fn defer_external_facts_and_long_reads_without_losing_late_signals() {
    let d = Detector::default();
    let temp = tempfile::tempdir().unwrap();
    let macros = temp.path().join("m4");
    fs::create_dir(&macros).unwrap();
    let name = macros.join("sample.m4");
    let local = Input::Local(&LocalFiles);
    assert_eq!(
        d.resolve(name.to_str(), "".into(), local)
            .filetype
            .as_deref(),
        Some("m4")
    );
    fs::write(temp.path().join("configure.ac"), "").unwrap();
    assert!(
        d.resolve(name.to_str(), "".into(), Input::Foreground)
            .pending
    );
    let result = d.resolve(name.to_str(), "".into(), local);
    assert!(!result.pending);
    assert_eq!(result.filetype.as_deref(), Some("config"));

    let text = format!("{}provider \"aws\" {{}}", "\n".repeat(2048));
    assert!(
        d.resolve(Some("main.tf"), text.as_str().into(), Input::Foreground)
            .pending
    );
    assert_eq!(
        d.detect(Some("main.tf"), &text).filetype.as_deref(),
        Some("terraform")
    );
    let text = format!("{}<?xml", "語".repeat(5000));
    assert!(
        d.resolve(Some("main.ts"), text.as_str().into(), Input::Foreground)
            .pending
    );
    assert_eq!(
        d.detect(Some("main.ts"), &text).filetype.as_deref(),
        Some("xml")
    );
}

#[test]
fn registering_a_provider_keeps_stock_rules_unless_a_selector_overrides_them() {
    let mut detector = Detector::default();
    detector.extensions.add_default("ts", "typescript");
    assert_eq!(
        detector
            .detect(Some("demo.ts"), "<?xml")
            .filetype
            .as_deref(),
        Some("xml")
    );
    detector.extensions.replace("special", ["ts".into()]);
    assert_eq!(
        detector
            .detect(Some("demo.ts"), "<?xml")
            .filetype
            .as_deref(),
        Some("special")
    );
    detector.extensions.replace("special", ["alt".into()]);
    assert_eq!(
        detector
            .detect(Some("demo.ts"), "<?xml")
            .filetype
            .as_deref(),
        Some("xml")
    );
}

#[test]
fn backup_retries_and_shell_directives_preserve_neovim_precedence() {
    let mut d = Detector::default();
    d.environment.cwd = "/project".into();
    let config = d.detect(Some("sample.conf.bak"), "");
    assert_eq!(config.filetype.as_deref(), Some("conf"));
    assert_eq!(config.origin, Origin::Backup);
    assert!(!config.fallback);
    assert_eq!(
        d.detect(Some("requirements/dev.txt"), "")
            .filetype
            .as_deref(),
        Some("requirements")
    );
    assert_eq!(
        d.detect(Some("requirements/dev.txt~"), "")
            .filetype
            .as_deref(),
        Some("text")
    );
    assert_eq!(d.detect(Some("run"), "#!bash").dialect, Dialect::None);
    assert_eq!(
        d.detect(Some("run"), "#!/bin/bash").dialect,
        Dialect::Shell("bash")
    );
    assert_eq!(
        d.detect(Some("run"), "#!/usr/bin/env env")
            .filetype
            .as_deref(),
        Some("conf")
    );
    assert_eq!(d.detect(Some("run"), "emulate -L zsh").filetype, None);
    assert_eq!(
        d.detect(Some("run"), "#!/usr/bin/env -u MODE sh")
            .filetype
            .as_deref(),
        Some("conf")
    );
    d.extended_env = true;
    assert_eq!(
        d.detect(Some("run"), "#!/usr/bin/env -u MODE sh")
            .filetype
            .as_deref(),
        Some("sh")
    );
}

#[test]
fn a_new_rpm_configuration_file_has_the_type_of_the_original() {
    let detector = Detector::default();
    let detect = |path| detector.detect(Some(path), "").filetype;
    assert_eq!(detect("/etc/app.toml.rpmnew").as_deref(), Some("toml"));
    assert_eq!(
        detect("/etc/app.toml.rpmnew"),
        detect("/etc/app.toml.rpmsave")
    );
}

#[test]
fn xhtml_without_an_extension_is_not_plain_html() {
    let detector = Detector::default();
    for (dtd, expected) in [
        ("-//W3C//DTD XHTML 1.0 Transitional//EN", "xhtml"),
        ("-//W3C//DTD HTML 4.01//EN", "html"),
    ] {
        let text = format!("<!DOCTYPE html PUBLIC \"{dtd}\">\n");
        let found = detector.detect(Some("page"), &text);
        assert_eq!(found.filetype.as_deref(), Some(expected), "{dtd}");
    }
}
