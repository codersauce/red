//! Frozen Neovim 0.12.6 behavior. See scripts/filetype/generate.py for
//! provenance and docs/filetype-detection/RESEARCH.md for the original audit.
use red_filetype::{Detector, Dialect, Environment, FileFacts, Input, Options, Preference, Rule};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Fixture {
    path: String,
    text: String,
    ft: String,
    neovim: Vec<String>,
    fallback: Option<bool>,
    metadata: Option<Value>,
    test: String,
    globals: BTreeMap<String, Preference>,
    env: BTreeMap<String, String>,
    hare_depth: Option<usize>,
    autoconf: bool,
}

impl FileFacts for Fixture {
    fn exists(&self, _: &str) -> bool {
        self.test == "Test_pacmanlog"
    }
    fn hare_module(&self, _: &str, depth: usize) -> bool {
        self.hare_depth.is_some_and(|d| d <= depth)
    }
    fn autoconf(&self, _: &str) -> bool {
        self.autoconf
    }
}

fn metadata(dialect: &Dialect) -> Value {
    match dialect {
        Dialect::None => json!({}),
        Dialect::Shell("ksh") => json!({"is_kornshell": 1}),
        Dialect::Shell(sh) => json!({format!("is_{sh}"): 1}),
        Dialect::Modula2 { dialect, extension } => {
            json!({"modula2": {"dialect": dialect,"extension": extension}})
        }
        Dialect::Make(kind) => json!({"make_flavor": kind}),
        Dialect::Assembly(name) => json!({"asmsyntax": name}),
        Dialect::DocBook { format, version } => json!({"docbk_type": format,"docbk_ver":version}),
        Dialect::Fvwm(v) => json!({"fvwm_version": v}),
        Dialect::MetaFun => json!({"mp_metafun": 1}),
        Dialect::PrintCap(kind) => json!({"ptcap_type": kind}),
        Dialect::Xfree86(v) => json!({"xf86conf_xfree86_version": v}),
    }
}

/// Probes where Neovim has a mistake that Red's generator corrects: the
/// misspelled `.rmpnew`, and an XHTML signature that is escaped twice.
const CORRECTED: [(&str, &str); 3] = [
    ("file.rs.rmpnew", ""),
    ("<!DOCTYPE x PUBLIC \"-//W3C//DTD XHTML 1.0//EN\">", "xhtml"),
    (r"\<DTD\s\XHTML\s", ""),
];

fn verify(input: &str, count: usize) {
    let mut failures = Vec::new();
    assert_eq!(input.lines().count(), count);
    for (i, raw) in input.lines().enumerate() {
        let case: Fixture = serde_json::from_str(raw).unwrap();
        // Neovim's Test_other_type installs an autocommand that replaces only
        // weak guesses. Exercise the equivalent user rule.
        let mut options = Options {
            preferences: case.globals.clone(),
            modelines: if case.test == "Test_help_file" { 0 } else { 5 },
            ..Default::default()
        };
        if case.test == "Test_other_type" {
            options.rules.push(Rule {
                filetype: "testfile".into(),
                pattern: ".*".into(),
                contents: None,
                callback: None,
                priority: 0,
                fallback_only: true,
            });
        }
        let mut detector = Detector::new(&options).unwrap();
        detector.environment = Environment {
            cwd: "/example".into(),
            home: Some("/example/home".into()),
            xdg_config_home: Some("/example/xdg".into()),
            gnupg_home: Some("/example/gnupg".into()),
            term: case.env.get("TERM").cloned().unwrap_or_default(),
            shell: "sh".into(),
        };
        let name = case
            .path
            .replace("${HOME}", "/example/home")
            .replace("${XDG_CONFIG_HOME}", "/example/xdg")
            .replace("${GNUPGHOME}", "/example/gnupg");
        let mut expected = case.neovim.clone();
        if expected.is_empty() {
            expected.push(case.ft.clone());
        }
        if let Some((_, corrected)) = CORRECTED
            .iter()
            .find(|(probe, _)| [case.path.as_str(), case.text.as_str()].contains(probe))
        {
            expected = vec![corrected.to_string()];
        }
        let found = detector.resolve(Some(&name), case.text.as_str().into(), Input::Local(&case));
        let actual = found.filetype.as_deref().unwrap_or("");
        if !expected.iter().any(|id| id == actual)
            || case.fallback.is_some_and(|v| v != found.fallback)
            || case
                .metadata
                .as_ref()
                .is_some_and(|m| *m != metadata(&found.dialect))
            || found.pending
        {
            failures.push(format!("line {} {raw:.190} => {found:?}", i + 1));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn upstream_filenames_scripts_and_buffer_scenarios() {
    verify(include_str!("upstream.jsonl"), 2438 + 313);
}

#[test]
fn supplemental_probes() {
    verify(
        include_str!("../../../docs/filetype-detection/probes.jsonl"),
        601,
    );
}
