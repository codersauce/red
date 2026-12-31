use super::*;
use serde_json::json;

fn rules(deny: &[&str], ask: &[&str]) -> Rules {
    Rules::from_settings(&json!({"effective": {"permissions": {"deny": deny, "ask": ask}}}))
}

/// Rules for the lines below, each with what Claude Code 2.1.358 did with them.
fn table() -> Rules {
    rules(
        &[
            "Bash(no1 *)",
            "Bash(exact one two)",
            "Bash(pre:*)",
            "Bash(* --bad *)",
            "Bash(star*)",
            "Bash(mid * end)",
            "Bash(col:* x)",
            "Bash(two  spaces)",
            "Bash(git push *)",
            "Bash(paren(x) *)",
        ],
        &["Bash(ask1 *)", "Bash(ask2)"],
    )
}

fn verdicts(rules: &Rules, lines: &[&str], expected: fn(&Verdict) -> bool) {
    let wrong: Vec<_> = lines
        .iter()
        .map(|line| (line, rules.check(line, Some(Path::new("/work/project")))))
        .filter(|(_, verdict)| !expected(verdict))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_line_that_claude_code_denies_is_denied() {
    let lines = [
        "no1",
        "no1 a",
        " no1 a",
        "no1\ta",
        "no1  a",
        "exact one two",
        "exact  one two",
        "exact \"one\" two",
        "exact 'one two'",
        "exact one \"t\"wo",
        "\"exact\" one two",
        "exact one two;",
        "exact one two # c",
        "exact one two > /dev/null",
        "exact one two 2>&1",
        "pre",
        "pre a",
        "x --bad y",
        "'x' --bad y",
        "star",
        "starlight",
        "star\\light",
        "mid a end",
        "mid \"a end\"",
        "two  spaces",
        "git push",
        "git  push origin",
        "git \"push\" origin",
        "git \\\n push x",
        "git > log push origin",
        "git push > log origin",
        "/usr/bin/git push",
        "paren(x) y",
        // Lines with more than one command.
        "ok && no1 a",
        "ok&&no1 a",
        "ok || no1 a",
        "ok; no1 a",
        "ok | no1 a",
        "ok|no1 a",
        "no1|ok",
        "ok |& no1 a",
        "ok & no1 a",
        "ok\nno1 a",
        "ask1 a && no1 b",
        "no1 a &",
        "no1 a &&",
        "no1 \"unclosed",
        ";no1 a",
        "ok &&& no1 a",
        "ok 2>&1 | tee f | no1 a",
        "ok <<<x; no1 a",
        // Redirections and variables.
        "no1 a > f",
        "no1<a.txt",
        "> f no1 a",
        "2>/dev/null no1 a",
        "A=1 no1 a",
        "A=1 B=\"x y\" no1 a",
        "A=$(ok) no1 a",
        "A+=1 no1 a",
        "A[0]=1 no1 a",
        "X=no1; $X a",
        "X=no1; \"$X\" a",
        "X=no1; ${X} a",
        "X=1 && Y=no1 && $Y",
        "export X=no1; $X a",
        // Commands that run another one.
        "timeout 5 no1 a",
        "timeout -s KILL 5 no1 a",
        "timeout --signal=KILL 5s no1 a",
        "timeout --signal KILL 5 no1 a",
        "timeout -k 5 5 no1 a",
        "timeout 5 nice no1 a",
        "time no1 a",
        "time -p no1 a",
        "time (no1 a)",
        "nice no1 a",
        "nice -n 10 no1 a",
        "nice -10 no1 a",
        "nohup no1 a",
        "stdbuf -oL no1 a",
        "stdbuf -o L no1 a",
        "command no1 a",
        "command -p no1 a",
        "command -- no1 a",
        "builtin no1 a",
        "builtin command no1 a",
        "exec no1 a",
        "exec -a z no1 a",
        "noglob no1 a",
        "nocorrect no1 a",
        "xargs no1 a",
        "xargs -n1 no1 a",
        "xargs -n 1 git push",
        "echo x | xargs no1",
        "echo x | xargs -I{} no1 {}",
        "xargs -I {} no1 {}",
        "env no1 a",
        "env A=1 no1 a",
        "env -i no1 a",
        "env -u X no1 a",
        "env -S 'no1 a'",
        "/usr/bin/env no1 a",
        "sudo no1 a",
        "sudo -u x no1 a",
        "sudo --user x no1 a",
        "sudo -- no1 a",
        "doas no1 a",
        "watch no1 a",
        "setsid no1 a",
        "flock /tmp/l no1 a",
        "strace -f -o f -s 9 no1 a",
        "strace -e trace=x -f no1 a",
        "ltrace no1 a",
        "taskset 1 no1 a",
        "taskset -c 1 no1 a",
        "chrt 1 no1 a",
        "nsenter no1 a",
        "unshare no1 a",
        "pkexec no1 a",
        "nohup sudo timeout 3 env A=1 no1 a",
        // Commands inside others.
        "echo $(no1 a)",
        "echo \"$(no1 a)\"",
        "echo `no1 a`",
        "echo \"`no1 a`\"",
        "echo ${x:-$(no1 a)}",
        "echo $((1+$(no1 a)))",
        "(no1 a)",
        "{ no1 a; }",
        "( ok; (no1 a) )",
        "for x in 1; do no1 $x; done",
        "while no1 a; do break; done",
        "while read l; do no1 $l; done < f",
        "if no1 a; then ok; fi",
        "if [ -f x ]; then no1 a; else ok; fi",
        "! no1 a",
        "case x in x) no1 a;; esac",
        "select x in a; do no1 a; done",
        "f() { no1 a; }; f",
        "function f { no1 a; }; f",
        "[[ -n $(no1 a) ]]",
        "((x=1)); no1 a",
        "ok <(no1 a)",
        "ok <<< \"$(no1 a)\"",
        "ok <<E\n$(no1 a)\nE",
        "cat <<E | no1 a\nx\nE",
        // Other ways to write its name.
        "\\no1 a",
        "'no1' a",
        "n'o'1 a",
        "no1\\ a",
        "./no1 a",
        "/usr/bin/no1 a",
        // Another shell's syntax.
        "begin; no1 a; end",
        "echo (no1 a)",
        "if no1 a; ok; end",
        // Claude Code runs these. Red sees the command all the same.
        "and no1 a",
        "not no1 a",
        "- no1 a",
        "~/no1 a",
        "coproc no1 a",
        "nice -n10 -- no1 a",
        "timeout 5 -- no1 a",
        "parallel no1 ::: a",
        "repeat 2 no1 a",
        "xargs -rn 1 no1 a",
        "sudo -nu x no1 a",
        "find . -exec no1 {} \\;",
        "find . -name a.txt -execdir no1 {} +",
        "sh -c 'no1 a'",
        "bash -lc 'ok; no1 a'",
        "/bin/sh -c \"sh -c 'no1 a'\"",
        "eval no1 a",
        "eval 'no1 a'",
        "trap 'no1 a' EXIT",
    ];
    verdicts(&table(), &lines, |verdict| {
        matches!(verdict, Verdict::Deny(_))
    });
}

#[test]
fn a_plain_line_without_a_match_is_clear() {
    let lines = [
        "no1a",
        "exact one two three",
        "prefix",
        "pre:a",
        "x --bad",
        "--bad y",
        "mid end",
        "mid a b end x",
        "two spaces",
        "git pushx",
        "ask2 a",
        "cargo test && cargo clippy --all-targets -- -D warnings",
        "RUST_LOG=debug cargo test 2>&1 | tee log",
        "ok &",
        "echo no1 a",
        "echo \"no1 a\"",
        "echo 'x; no1 a'",
        "echo '$(no1 a)'",
        "echo x # no1 a",
        "# no1 a",
        "echo x > no1 a",
        "command -v no1 a",
        "timeout 5 echo no1 a",
        "nice -n 5 echo no1",
        "time -f x echo no1 a",
        "sh build.sh",
        "git commit -m 'no1 a'",
        "git commit -m 'Done!'",
        "test a != b",
        "grep \"a$\" b",
        "cargo test \\\n  --all-targets\\\n  --release",
    ];
    verdicts(&table(), &lines, |verdict| *verdict == Verdict::Clear);
}

#[test]
fn a_line_that_red_cannot_compare_is_a_doubt() {
    let lines = [
        "$X a",
        "$(echo no1) a",
        "no$(echo 1) a",
        "no1$IFS a",
        "no1${IFS}a",
        "$'\\x6eo1' a",
        "$\"no1\" a",
        "git $\"push\" origin",
        "git pu\\\nsh origin",
        "{no1,a}",
        "git pu{sh,} origin",
        "git pus{h..h} origin",
        "!no1",
        "!!",
        "echo \"!no1\"",
        "^ok^no1",
        "fc -s no1",
        "=no1 a",
        "n?1 a",
        "echo $HOME",
        "for f in a b; do ok $f; done",
        "sudo apt install no1",
        "env -u no1 ok",
        "find . -exec ok {} \\;",
        "echo 'no1 a' | sh",
        "bash",
        "bash -c ok",
        "eval ok",
        "alias z='no1 a'",
        "ok <<E\nno1 a\nE",
        "ok \"unclosed no1 a",
        "unset ok",
        "echo 'no1 a' | bash -s x",
        "echo 'no1 a' | bash -O extglob",
        "echo 'no1 a' | sh /dev/stdin",
        "echo 'no1 a' | . /dev/stdin",
        "su -c 'no1 a'",
        "echo no1 | xargs -I{} ok {}",
        "echo no1 | xargs --replace={} ok {}",
    ];
    verdicts(&table(), &lines, |verdict| *verdict == Verdict::Unknown);
}

#[test]
fn a_line_built_to_take_long_is_a_doubt() {
    const BYTES: usize = 16 * 1024;
    let repeated = |part: &str| part.repeat(BYTES / part.len());
    let doubling: String = (1..500)
        .map(|i| format!("a{i}=$a{0}$a{0};", i - 1))
        .collect();
    let start = std::time::Instant::now();
    for line in [
        repeated("sh -c "),
        repeated("sudo "),
        repeated("xargs "),
        repeated("timeout --a "),
        repeated("find -exec "),
        repeated("("),
        repeated("$("),
        repeated("\"$("),
        repeated("{ "),
        repeated("if "),
        repeated("(") + &repeated(")"),
        repeated("$(") + &repeated(")"),
        format!("a0=long;{doubling} $a499"),
    ] {
        assert_eq!(table().check(&line, None), Verdict::Unknown, "{:.20}", line);
    }
    let elapsed = start.elapsed();
    assert!(elapsed.as_secs() < 20, "{elapsed:?}");
    // The denied command is still found where Red looks.
    let line = "(".repeat(500) + "no1 a" + &")".repeat(500);
    assert!(matches!(table().check(&line, None), Verdict::Deny(_)));
}

#[test]
fn nested_commands_stay_within_one_limit() {
    let nested = |start: &str, end: &str, count| start.repeat(count) + "x" + &end.repeat(count);
    let long_value = format!("a={};", "x".repeat(MAX_VALUE_BYTES));
    let mut lines = vec![
        // Few bytes that become many.
        format!("{long_value} c {}", "$a".repeat(6000)),
        format!(
            "{long_value} timeout {}{}",
            "--b ".repeat(300),
            "$a ".repeat(4000)
        ),
        long_value + &nested("c $a$a$a $(", ")", 150),
        format!("eval {}", "$(eval a) ".repeat(1500)),
    ];
    for count in [8, 16, 20, 22, 26, 40, 100, 1000] {
        lines.push(nested("eval $(", ")", count));
    }
    for (start, end) in [
        ("sh -c $(", ")"),
        ("trap $(", ")"),
        ("alias $(", ")"),
        ("eval \"$(", ")\""),
        ("eval <(", ")"),
        ("eval a=$(", ")"),
        ("timeout 1 eval $(", ")"),
        ("env sh -c $(", ")"),
        ("a=$(eval $a ", ")"),
        ("eval $(cat <<E\n", "\nE\n)"),
    ] {
        lines.push(nested(start, end, 30));
    }
    for script in lines {
        let mut line = Line::default();
        line.read(&script, 0);
        let found = line.commands.iter().chain(&line.arguments);
        let bytes: usize = found.map(String::len).sum();
        assert!(line.is_unclear, "{script:.40}");
        assert!(line.work <= MAX_WORK, "{script:.40}: {}", line.work);
        assert!(bytes <= 2 * MAX_WORK, "{script:.40}: {bytes}");
    }
}

#[test]
fn a_denied_command_is_found_next_to_nested_ones() {
    let nested = "eval $(".repeat(40) + "x" + &")".repeat(40);
    let inside = "eval $(".repeat(40) + "no1 a" + &")".repeat(40);
    let lines = [
        format!("no1 a; {nested}"),
        format!("{nested}; no1 a"),
        format!("ask1 a; {nested}; no1 a"),
        inside,
    ];
    let lines: Vec<_> = lines.iter().map(String::as_str).collect();
    verdicts(&table(), &lines, |it| matches!(it, Verdict::Deny(_)));
    let asks = format!("{nested}; ask1 a");
    verdicts(&table(), &[&asks], |it| matches!(it, Verdict::Ask(_)));
}

#[test]
fn a_long_line_without_nesting_is_compared_whole() {
    let script = "a;".repeat(8 * 1024 - 4);
    assert_eq!(table().check(&script, None), Verdict::Clear);
    let verdict = table().check(&(script + "no1 a"), None);
    assert!(matches!(verdict, Verdict::Deny(_)));
}

#[test]
fn an_ask_rule_is_named_and_comes_after_a_deny_rule() {
    let ask = Verdict::Ask("Bash(ask1 *)".into());
    for line in ["ask1 a", "echo a && ask1 b", "echo $(ask1 a)", "sudo ask1"] {
        assert_eq!(table().check(line, None), ask, "{line}");
    }
    assert_eq!(
        table().check("ask2", None),
        Verdict::Ask("Bash(ask2)".into())
    );
    let both = rules(&["Bash(git push *)"], &["Bash(git *)"]);
    assert_eq!(
        both.check("git status; git push", None),
        Verdict::Deny("Bash(git push *)".into())
    );
}

#[test]
fn a_rule_for_every_command_matches_every_command() {
    for rule in ["Bash", "Bash(*)", "*", "B*"] {
        let verdict = rules(&[], &[rule]).check("cargo test", None);
        assert_eq!(verdict, Verdict::Ask(rule.into()));
        for line in [
            "> file",
            ">> file",
            "X=1",
            "X=1 Y=2",
            "[[ -f a ]]",
            "((x=1))",
        ] {
            let verdict = rules(&[rule], &[]).check(line, None);
            assert_eq!(verdict, Verdict::Deny(rule.into()), "{line}");
        }
    }
    let one = rules(&["Bash(ls *)"], &[]);
    verdicts(&one, &["> ls", "X=1"], |verdict| *verdict == Verdict::Clear);
    let parts = rules(&["Bash(X=*)", "Bash(> *)"], &[]);
    let lines = ["X=1 Y=2", "ls; X=1", "ls; > file", "nohup X=1"];
    verdicts(&parts, &lines, |verdict| {
        matches!(verdict, Verdict::Deny(_))
    });
    // Neither do these concern Red's commands, nor does Claude Code apply them to its own.
    let others = [
        "Bash()",
        "Bash(run_in_background:true)",
        "WebFetch",
        "mcp__red__write_file",
        "Read",
        "Edit",
    ];
    assert_eq!(
        rules(&others, &others).check("cat .env", None),
        Verdict::Clear
    );
    // Only Claude Code could say what this means.
    assert_eq!(rules(&["Bash(ls"], &[]).check("ok", None), Verdict::Unknown);
}

#[test]
fn a_rule_about_files_leads_to_a_question_for_lines_with_a_file() {
    let rules = rules(&["Read(~/secrets/**)", "Edit(notes)"], &["Read(asked)"]);
    let lines = [
        "cat .env",
        "cat < a",
        "echo x > a",
        "ls secrets",
        "rm notes",
        "cat *",
        "grep -r x .",
        "cp a/b c",
        "tool --config=a.toml",
        "nice cat notes",
        "cat n[o]tes",
        "X=a; cat $X",
    ];
    verdicts(&rules, &lines, |verdict| *verdict == Verdict::Unknown);
    let lines = [
        "cargo test",
        "git status",
        "make install",
        "echo x > /dev/null",
        "make 2>&1",
        "cat asked",
    ];
    verdicts(&rules, &lines, |verdict| *verdict == Verdict::Clear);

    let all = super::tests::rules(&["Read(**)"], &[]);
    assert_eq!(all.check("cat a", None), Verdict::Unknown);
    assert_eq!(all.check("ls -l", None), Verdict::Clear);
    for rule in [
        "Read(~/**)",
        "Read(./*)",
        "Read(~/*key*)",
        "Read(~/a/*key*)",
    ] {
        let verdict = super::tests::rules(&[rule], &[]).check("cat mykey", None);
        assert_eq!(verdict, Verdict::Unknown, "{rule}");
    }
}

#[test]
fn the_case_of_a_command_name_does_not_count() {
    let rules = rules(
        &["Bash(git push *)", "Bash(rm *)", "Bash(Rscript *)"],
        &["Bash(Tool*-X *)"],
    );
    let denied = [
        "GIT push x",
        "Git push",
        "/usr/bin/GIT push x",
        "NICE git push x",
        "nice GIT push x",
        "SH -c 'git push x'",
        "FIND . -exec git push x",
        "XARGS git push",
        "X=1 RM -f x",
        "ok && Rm x",
        "\"GIT\" push x",
        "rscript x",
        "Rscript x",
        "git\u{17f}h; RM x",
    ];
    verdicts(&rules, &denied, |it| matches!(it, Verdict::Deny(_)));
    let asked = ["tool a -X b", "TOOL a -X b"];
    verdicts(&rules, &asked, |it| matches!(it, Verdict::Ask(_)));
    // These letters can also stand for `sh` and `k`.
    let doubts = ["\u{17f}h x", "\u{212a}ill x", "SUDO ls", "GIT p* x"];
    verdicts(&rules, &doubts, |it| *it == Verdict::Unknown);
    // Only the name: `-D` and `-d` differ, and so do `X` and `x`.
    let rules = super::tests::rules(
        &["Bash(git branch -D *)", "Bash(git*tag*-D *)", "Bash(X=*)"],
        &["Bash(*Deploy*-X)"],
    );
    let clear = [
        "git branch -d x",
        "GIT branch -d x",
        "git tag -d x",
        "GIT tag -d x",
        "x=1",
        "R --version",
        "mydeploy -x",
        "my Deploy -x",
    ];
    verdicts(&rules, &clear, |it| *it == Verdict::Clear);
    let denied = ["GIT tag -D x", "Git tag a -D x"];
    verdicts(&rules, &denied, |it| matches!(it, Verdict::Deny(_)));
    let asked = ["mydeploy -X", "MYDEPLOY a -X"];
    verdicts(&rules, &asked, |it| matches!(it, Verdict::Ask(_)));
}

#[test]
fn both_ways_to_compare_agree_on_every_short_command() {
    let texts = |letters: &[char]| {
        let mut texts = vec![String::new()];
        for at in 0.. {
            if texts[at].len() == 4 {
                return texts;
            }
            texts.extend(
                letters
                    .iter()
                    .map(|c| format!("{}{c}", texts[at]))
                    .collect::<Vec<_>>(),
            );
        }
        unreachable!()
    };
    let commands = texts(&['a', 'A', ' ']);
    for pattern in texts(&['a', 'A', ' ', '*']) {
        let rule = Rule {
            text: String::new(),
            pattern,
        };
        let pattern = &rule.pattern;
        let bare = pattern.strip_suffix(" *").filter(|it| !it.contains('*'));
        for command in &commands {
            let agrees = |pattern: &str| overlap(pattern, command, name_length(command));
            let expected = agrees(pattern) || bare.is_some_and(agrees);
            assert_eq!(rule.matches(command), expected, "{pattern:?} {command:?}");
        }
    }
}

#[test]
fn options_before_a_subcommand_are_a_doubt() {
    let rules = rules(&["Bash(git push *)", "Bash(rm *)"], &["Bash(npm run a)"]);
    let doubts = [
        "git -C folder push x",
        "git -c a=b push",
        "git --no-pager push x",
        "nice git -C folder push x",
        "npm --prefix x run a",
    ];
    verdicts(&rules, &doubts, |it| *it == Verdict::Unknown);
    let clear = ["git -C folder status", "git commit -m push", "ls -l push"];
    verdicts(&rules, &clear, |it| *it == Verdict::Clear);
    let denied = ["git push -f", "rm -r x"];
    verdicts(&rules, &denied, |it| matches!(it, Verdict::Deny(_)));
}

#[test]
fn a_protected_file_is_found_inside_a_word() {
    let rules = rules(&["Read(notes)", "Read(caf\u{e9})"], &[]);
    let doubts = [
        "cat NOTES",
        "cat note\u{17f}",
        "cat cafe\u{301}",
        "dd if=notes",
        "tool --file=notes",
        "tool -fnotes",
        "tool -f=notes",
        "tool -d @notes",
        "git show HEAD:notes",
        "tool a,notes",
    ];
    verdicts(&rules, &doubts, |it| *it == Verdict::Unknown);
    let clear = ["ls -la", "tool --note=x", "tool a:b"];
    verdicts(&rules, &clear, |it| *it == Verdict::Clear);
    let all = super::tests::rules(&["Read(**)"], &[]);
    verdicts(&all, &["tool --file=a"], |it| *it == Verdict::Unknown);
    verdicts(&all, &["ls -la"], |it| *it == Verdict::Clear);
}

#[test]
fn an_argument_that_could_expand_to_a_match_is_a_doubt() {
    let rules = rules(
        &["Bash(git push *)", "Bash(rm -rf *)"],
        &["Bash(* --force)"],
    );
    let lines = [
        "git p* origin",
        "git pus? origin",
        "git p[aou]sh",
        "git p[]u]sh",
        "* origin",
        "rm *",
        "nice git p*",
        "make *",
    ];
    verdicts(&rules, &lines, |verdict| *verdict == Verdict::Unknown);
    let lines = ["git add p*.rs", "ls ?.rs", "git log a[12].rs", "rm -r *.rs"];
    verdicts(&rules, &lines, |verdict| *verdict == Verdict::Clear);

    let patterns = ["", "a", "ab", "*", "a*", "*b", "a*b", "*a*", "a*b*c", "**"];
    let texts = ["", "a", "b", "ab", "aab", "abc", "axbxc", "ba"];
    let overlap = |left: &str, right: &str| overlap(left, right, 0);
    for left in patterns {
        for right in patterns {
            let share = texts
                .iter()
                .any(|it| overlap(left, it) && overlap(right, it));
            assert!(!share || overlap(left, right), "{left} {right}");
        }
    }
    assert!(!overlap("a*", "b*") && !overlap("a*c", "*b") && !overlap("ab", "a"));
}

#[test]
fn what_xargs_adds_from_its_input_is_a_doubt() {
    let git = rules(&["Bash(git push *)", "Read(.env)"], &["Bash(npm publish)"]);
    let lines = [
        "echo push | xargs git",
        "echo push | xargs -n 1 git",
        "echo push | xargs nice git",
        "echo push | xargs timeout 5 git",
        "echo push | xargs xargs git",
        "echo publish | xargs npm",
        "echo git | xargs timeout 5",
        "echo .env | xargs cat",
    ];
    verdicts(&git, &lines, |verdict| *verdict == Verdict::Unknown);
    let push = ["echo x | xargs git push", "xargs -0 git push origin"];
    verdicts(&git, &push, |verdict| matches!(verdict, Verdict::Deny(_)));
    let git = rules(&["Bash(git push *)"], &["Bash(npm publish)"]);
    let lines = ["ls | xargs grep x", "ls | xargs git add", "xargs npm test"];
    verdicts(&git, &lines, |verdict| *verdict == Verdict::Clear);
}

#[test]
fn a_line_that_runs_in_a_protected_folder_is_a_doubt() {
    let folders = |rule: &str, folder: &str| {
        let folder = (!folder.is_empty()).then(|| Path::new(folder));
        rules(&[rule], &[]).check("cat key", folder)
    };
    for (rule, folder) in [
        ("Read(~/secrets/**)", "/home/me/secrets"),
        ("Read(~/secrets/**)", "/home/me/Secrets/deep"),
        ("Read(~/secrets)", "/home/me/secrets"),
        ("Read(//srv/a/*/keys/k*)", "/srv/a/b/keys"),
        ("Edit(config/*)", "/work/config"),
        ("Read(~/sec*/**)", "/home/me/secrets"),
        ("Read(~/a/sec*/**)", "/home/me/a/Secrets/deep"),
        ("Read(~/a/s?crets/*)", "/home/me/a/secrets"),
        ("Read(~/a/[rs]ecrets)", "/home/me/a/secrets"),
        ("Read(~/My\\ Keys/**)", "/home/me/My Keys"),
        ("Read(~/secrets/**)", ""),
    ] {
        assert_eq!(folders(rule, folder), Verdict::Unknown, "{rule} {folder}");
    }
    for (rule, folder) in [
        ("Read(~/secrets/**)", "/home/me"),
        ("Read(//srv/a/keys/**)", "/srv/a/b"),
        ("Read(~/a/sec*/**)", "/home/me/a/other"),
        ("Read(.env)", "/work"),
        ("Read(.env)", ""),
        ("Bash(rm *)", ""),
    ] {
        assert_eq!(folders(rule, folder), Verdict::Clear, "{rule} {folder}");
    }
    let env = rules(&["Read(.env)"], &[]);
    let lines = ["cd - && cat key", "popd; cat key", "cd; cat key"];
    verdicts(&env, &lines, |verdict| *verdict == Verdict::Unknown);
}

#[cfg(unix)]
#[test]
fn a_link_into_a_protected_folder_is_a_doubt() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    for folder in ["work/sub", "work/plain", "secrets"] {
        std::fs::create_dir_all(root.path().join(folder)).unwrap();
    }
    std::fs::write(root.path().join("secrets/key"), "").unwrap();
    for (to, link) in [
        ("secrets", "work/link"),
        ("secrets/key", "work/one"),
        ("secrets", "work/sub/deep"),
        ("work/plain", "work/other"),
    ] {
        std::os::unix::fs::symlink(root.path().join(to), root.path().join(link)).unwrap();
    }
    let rules = rules(&["Read(~/secrets/**)"], &[]);
    let check = |line: &str| rules.check(line, Some(&work));
    for line in [
        "cd link && cat key",
        "cat one",
        "grep -r x link",
        "cd sub && cat deep",
        "cd sub && cd deep && cat key",
    ] {
        assert_eq!(check(line), Verdict::Unknown, "{line}");
    }
    for line in [
        "cd plain && cat key",
        "cat other",
        "cd sub && ls",
        "cat deep",
    ] {
        assert_eq!(check(line), Verdict::Clear, "{line}");
    }
}

#[test]
fn a_hook_of_the_user_for_bash_is_a_doubt() {
    let check = |matcher: Value| {
        let hooks = json!({"PreToolUse": [{"matcher": matcher, "hooks": []}]});
        Rules::from_settings(&json!({"effective": {"hooks": hooks}})).check("ok", None)
    };
    for matcher in ["", "*", "Bash", "Edit|Bash", "Edit, Bash", "B.*", "^Edit"] {
        assert_eq!(check(json!(matcher)), Verdict::Unknown, "{matcher}");
    }
    assert_eq!(check(Value::Null), Verdict::Unknown);
    for matcher in ["Edit|Write", "WebFetch"] {
        assert_eq!(check(json!(matcher)), Verdict::Clear, "{matcher}");
    }
}

#[test]
fn an_answer_in_an_unknown_form_is_a_doubt() {
    assert_eq!(Rules::default().check("ok", None), Verdict::Unknown);
    for reply in [
        json!(null),
        json!({}),
        json!({"effective": []}),
        json!({"effective": {"permissions": {"deny": "Bash"}}}),
        json!({"effective": {"permissions": {"ask": [{"tool": "Bash"}]}}}),
        json!({"effective": {"hooks": {"PreToolUse": {}}}}),
    ] {
        assert_eq!(
            Rules::from_settings(&reply).check("ok", None),
            Verdict::Unknown,
            "{reply}"
        );
    }
    for reply in [
        json!({"effective": {}}),
        json!({"effective": {"permissions": {"allow": ["Bash"]}}}),
    ] {
        assert_eq!(
            Rules::from_settings(&reply).check("rm $X", None),
            Verdict::Clear,
            "{reply}"
        );
    }
}

#[tokio::test]
async fn files_that_do_not_answer_are_not_waited_for() {
    let (hold, held) = std::sync::mpsc::channel::<()>();
    let answer = in_time(Duration::from_millis(20), move || held.recv()).await;
    assert!(answer.is_none());
    drop(hold);
    assert_eq!(in_time(FILES_LIMIT, || 7).await, Some(7));
}

#[tokio::test]
async fn a_check_with_a_time_limit_says_the_same() {
    let rules = Arc::new(rules(
        &["Bash(no *)", "Read(~/secrets/**)"],
        &["Bash(ask *)"],
    ));
    let folder = || Some(PathBuf::from("/work/project"));
    for line in ["no x", "ask x", "ls", "cat secrets/key"] {
        let expected = rules.check(line, folder().as_deref());
        assert_eq!(
            rules.check_in_time(line, folder()).await,
            expected,
            "{line}"
        );
    }
    // What is left when the files don't answer.
    assert!(matches!(rules.check("no x", None), Verdict::Deny(_)));
    assert!(matches!(rules.check("ask x", None), Verdict::Ask(_)));
    assert_eq!(rules.check("ls", None), Verdict::Unknown);
}

/// The words behind the file belong to the command in front of the redirect.
#[test]
fn a_denied_command_is_found_around_a_redirect() {
    let git = rules(&["Bash(git push *)"], &[]);
    let mut lines = Vec::new();
    for command in [
        "git >f push x",
        "git > f push x",
        "git 2>&1 push x",
        "git >f push 2>g x",
        "git >f 2>g push x",
        "git >&- push x",
        "git 2>&- push x",
        "git <&- push x",
        "git &>f push x",
        "git <f push x",
        "git <<<a push x",
        "nice git >f push x",
        "X=1 git >f push x",
        ">f git push x",
        ">f git >g push x",
        "X=1 >f git push x",
        "X=1 Y=2 >f git push x",
        "git {fd}>f push x",
        "{fd}>f git push x",
        "git 12>f push x",
        "git \"push\" >f x",
        "git >f 'push' x",
    ] {
        lines.push(command.to_string());
        for around in [
            "ls && _",
            "ls || _",
            "ls | _",
            "! _",
            "ls && ls | _",
            "ls && ! _",
            "ls; _",
            "_ && ls",
            "_ | ls",
            "_ &",
            "echo $(ls && _)",
            "echo \"$(_)\"",
            "(ls && _)",
            "{ ls && _; }",
            "if true; then ls && _; fi",
            "if ls && _; then ls; fi",
            "while ls | _; do ls; done",
            "for a in b; do ls && _; done",
            "case a in a) ls && _;; esac",
            "f() { ls && _; }",
        ] {
            lines.push(around.replace('_', command));
        }
    }
    for heredoc in [
        "git <<E push x\na\nE",
        "ls && git <<E push x\na\nE",
        "git <<E >f push x\na\nE",
        "git <<E push >f x\na\nE",
        "ls | git >f <<E push x\na\nE",
        "ls <<E | git >f push x\na\nE",
        "ls <<E && git >f push x\na\nE",
    ] {
        lines.push(heredoc.to_string());
    }
    let lines: Vec<_> = lines.iter().map(String::as_str).collect();
    verdicts(&git, &lines, |it| matches!(it, Verdict::Deny(_)));

    let others = [
        "git && ls >f push x",
        "git | ls >f push x",
        "git; ls >f push x",
        "ls >f push x | git",
        "ls >f push x && git",
        "git >push x",
        "git > push x",
        "! git >push x",
        "ls && git >push x",
        "git >f",
        "git log >f push x",
    ];
    verdicts(&git, &others, |it| !matches!(it, Verdict::Deny(_)));

    let declared = rules(&["Bash(export A=1)"], &[]);
    let lines = ["export >f A=1", "ls && export >f A=1"];
    verdicts(&declared, &lines, |it| matches!(it, Verdict::Deny(_)));
}

/// `-9` is no file number, and zsh reads only one digit as one. Older versions of Bash and
/// fish don't know `{fd}`.
#[test]
fn a_word_before_a_redirect_is_read_as_every_shell_does() {
    let kill = rules(
        &["Bash(kill -9 *)", "Bash(kill 12 *)", "Bash(kill {fd} *)"],
        &[],
    );
    let lines = [
        "kill -9>f 1",
        "ls && kill -9>f 1",
        "kill -9>f",
        "kill -9<f 1",
        "kill 12>f 1",
        "ls | kill 12>f 1",
        "kill {fd}>f 1",
    ];
    verdicts(&kill, &lines, |it| matches!(it, Verdict::Deny(_)));
    let others = ["kill 9>f 1", "kill 2>&1 1", "kill 1 12>f", "kill 1 -9>f"];
    verdicts(&kill, &others, |it| !matches!(it, Verdict::Deny(_)));
    let kill = rules(&["Bash(kill 1 *)", "Bash(kill 1)"], &[]);
    let lines = ["kill 9>f 1", "kill 12>f 1", "kill {fd}>f 1", "kill 2>&1 1"];
    verdicts(&kill, &lines, |it| matches!(it, Verdict::Deny(_)));
}

/// After an escaped space, `#` stands inside a word.
#[test]
fn an_escaped_space_does_not_start_a_comment() {
    let git = rules(&["Bash(git push *)"], &[]);
    let lines = [
        "ls \\ # ; git push x",
        "ls \\\t# ; git push x",
        "ls \\\u{b}# ; git push x",
        "ls \\\u{c}# ; git push x",
        "ls a \\ #b && git push x",
        "ls \\ #b && git >f push x",
        "\\ # ; git push x",
        "ls \\ ## ; git push x",
        "ls \\\\\\ # ; git push x",
        "ls \\ \\ # ; git push x",
        "ls \\ # ; ls \\ # ; git push x",
        "ls \\ # ; ls # git\nls \\ # ; git push x",
        "echo $(ls \\ # ; git push x)",
        "echo $(ls \\ # ; git push x\n)",
        "if true; then ls \\ # ; git push x\nfi",
        "ls a\\ # ; git push x",
        "ls \"a\"\\ # ; git push x",
        "ls $x\\ # ; git push x",
    ];
    verdicts(&git, &lines, |it| matches!(it, Verdict::Deny(_)));
    let doubt = ["ls \\ # a", "ls \\ # # ; git push x"];
    verdicts(&git, &doubt, |it| *it == Verdict::Unknown);
    let comments = [
        "ls # ; git push x",
        "ls \\\\ # ; git push x",
        "ls '\\ ' # ; git push x",
        "ls \"\\ \" # ; git push x",
    ];
    verdicts(&git, &comments, |it| *it == Verdict::Clear);
}

#[test]
fn a_keyword_behind_a_redirect_does_not_hide_a_command() {
    let git = rules(&["Bash(git push *)"], &[]);
    let lines = [
        "<f if true; then git push x; fi",
        "<f if git push x; then ls; fi",
        "<f if ls; then ls; else git push x; fi",
        "<f while git push x; do ls; done",
        "<f until ls; do git push x; done",
        "<f for a in b; do git push x; done",
        "<f { git push x; }",
        "time { git push x; }",
        "<f (git push x)",
        "<f ! git push x",
        "<f case a in a) git push x;; esac",
    ];
    verdicts(&git, &lines, |it| matches!(it, Verdict::Deny(_)));
}
