use super::*;

const ALL: [&str; 4] = ["bash", "sh", "zsh", "fish"];

#[test]
fn ordinary_lines_read_the_same_everywhere() {
    for line in [
        "cargo test --all -- --nocapture",
        "make -j4 && ./run.sh || echo failed; ls -la",
        "git commit -m 'a \"quoted\" word'",
        "git commit -m \"it's done\"",
        "git show HEAD^ HEAD~1 a..b origin/main",
        "grep -rn 'fn \\w+(' src | head -20",
        "grep \"a\\.b\" src",
        "FOO=1 BAR='a b' env | sort",
        "cat < in > out 2>&1",
        "ls *.rs src/**/*.rs",
        "git commit -m \"fix: don't # stop\"",
        r"git commit -m don\'t",
        r"cat a\ b/c.txt",
        r"grep -E '\bfn\b' src",
        "awk '{print $1, $2}' a",
        "git show stash@{0} a#b",
        "curl http://localhost/#a",
        r"echo \$x \# \(a\)",
        "RUST_LOG=debug cargo test 2>&1 | tee log",
        "X=$HOME/bin Y=$(date) make",
        "echo $HOME \"$x\" ${x} \"$(ls \"a b\")\"",
        "echo $((1 + $x))",
        "(cd a && make)",
        "[ a == b ]",
        "test a = b",
        "make > $x && if true; then ls $x; fi",
        "make &> $x; make >| $x",
        "make >f $x; make>f $x; make 2>&1 $x",
        "[ a != b ]; ! grep x a; find . ! -name x",
        "git commit -m \"it's\" -m 'fix!'",
        "echo a! \"a! b\" a!=b a ^a^b",
        r"echo a\!",
        "{ make a,b; ls; }",
        "ls && { make; }",
        "echo {} {a} ${x}",
        "echo $HOME \"$PATH:/x\" $(date) \"$(git log --format='%h %s' -1)\"",
        "find . -name '*.rs' -exec wc -l {} \\;",
        "ls a\\ b\\(1\\)",
        "curl 'https://a.b/?c=1&d=2'",
        "sleep 1 & wait",
        "echo a#b x=y --k=v 100% a,b:c@d",
        "sed -i '' 's/a/b/' f",
        "python3 -c 'print(1)'",
        "zsh run.sh",
        "",
    ] {
        for shell in ALL {
            let expected = Reading {
                line: line.to_string(),
                is_sure: true,
            };
            assert_eq!(read(Some(shell), line), expected, "{shell}");
        }
    }
    // These don't run in fish.
    for line in [
        "echo ${HOME} ${x:-a b} ${#x} ${x%.rs} \"${x}\" $? $$ $#",
        "diff <(ls a) <(ls b)",
        "sed 's/\\\\/x/' a | tr '\\\\' '/'",
        "for f in *; do echo \"$f\"; done; [ a = b ]; [[ $a == b ]]",
        "echo `date`",
        "case x in a) ls $x;; esac",
    ] {
        for shell in ["bash", "zsh"] {
            let reading = read(Some(shell), line);
            assert!(reading.is_sure, "{shell}: {line}");
            assert_eq!(reading.line, line);
        }
    }
    // Fish has other names for these two, and says so instead of running the line.
    for line in [
        "make; echo $?",
        "echo \"$?\" \"code: $?.\" $(echo $?)",
        "make > /tmp/log.$$; echo $$",
        "echo \"$$\" \"$$-a\" $$.log && ls",
    ] {
        let expected = Reading {
            line: line.to_string(),
            is_sure: true,
        };
        assert_eq!(read(Some("fish"), line), expected, "{line}");
    }
    assert!(read(Some("bash"), "make # all of it; now").is_sure);
    assert!(read(Some("fish"), "make # all of it; now").is_sure);
}

#[test]
fn a_line_that_a_shell_reads_in_its_own_way_is_a_doubt() {
    for (shell, line, read_as) in [
        ("fish", r"s\x75do x", "sudo x"),
        ("fish", r"\x73udo x", "sudo x"),
        ("fish", r"\X73udo x", "sudo x"),
        ("fish", r"\163udo x", "sudo x"),
        ("fish", r"s\u0075do x", "sudo x"),
        ("fish", r"s\U00000075do x", "sudo x"),
        ("fish", r"echo $(s\x75do x)", "echo $(sudo x)"),
        ("fish", r#"echo "$(s\x75do x)""#, r#"echo "$(sudo x)""#),
        ("fish", r"echo \x20", "echo ' '"),
        ("fish", r"echo \ #; s\x75do x", r"echo \ #; sudo x"),
        ("fish", r"echo \;#; s\x75do x", r"echo \;#; sudo x"),
        ("fish", r"echo \x27", r#"echo ''"'"''"#),
        ("fish", r"echo \cC", "echo '\u{3}'"),
        ("fish", r"echo 'a\'; b'", r#"echo 'a'"'"'; b'"#),
        (
            "fish",
            r"echo '\'' ; git push x #'",
            r#"echo ''"'"'' ; git push x #'"#,
        ),
        ("fish", r"echo 'a\\\''", r#"echo 'a\'"'"''"#),
        ("zsh", "# a; sudo x", "'#' a; sudo x"),
        ("zsh", "echo a #b; sudo x", "echo a '#'b; sudo x"),
        ("bash", r"$'\x73udo' x", "sudo x"),
        ("zsh", r"$'\x73u'do x", "sudo x"),
        ("sh", r"echo $'a b\'c'", r#"echo 'a b'"'"'c'"#),
    ] {
        let expected = Reading {
            line: read_as.to_string(),
            is_sure: false,
        };
        assert_eq!(read(Some(shell), line), expected, "{shell}: {line}");
    }
    // Other text, but the same words.
    for (line, read_as) in [
        (r"echo 'a\\'", r"echo 'a\'"),
        (r#"echo "\`a\`""#, r#"echo "\\\`a\\\`""#),
    ] {
        let expected = Reading {
            line: read_as.to_string(),
            is_sure: true,
        };
        assert_eq!(read(Some("fish"), line), expected, "{line}");
    }
    for shell in ALL {
        for line in [
            "{rm,-rf,x}",
            "rm -{r,f} x",
            "sud{o,} x",
            "echo {a, b}",
            "echo {1..3}",
            "$x push",
            "\"$x\" push",
            "a=1 $x push",
            "ls; ${x}do ls",
            "(ls && $x)",
            "$(echo rm) -rf x",
            "echo $($x)",
            "> a $x push",
            "2>&1 $x push",
            "a=1 >>f $x push",
            "case x in a) $x;; esac",
            "if true; then $x push; fi",
            "! $x push",
            "command $x push",
            "echo $(case x in a) ls;; esac)",
            "rm -{${x},f} y",
            "rm -{\"}\",f} y",
            r"rm -{\},f} y",
            "make 2>&1 | $x",
            "if $x; then ls; fi",
            "env a=1 $x push",
            "eval \"$x\"",
            "/usr/bin/sud? ls",
            "s*o ls",
            "echo 'a",
            "echo \"a",
            "echo $(ls",
            "git \\",
        ] {
            assert!(!read(Some(shell), line).is_sure, "{shell}: {line}");
        }
    }
    for (shell, lines) in [
        (
            "fish",
            &[
                "echo (sudo x)",
                "echo a&sudo x",
                "echo `sudo x`",
                "echo $x[1]",
                "echo $$x",
                "echo \"$$x\"",
                "echo $$_",
                "echo $$é",
                "echo $$$x",
                "echo $! $@ $*",
                "$? push",
                "$$ push",
                "echo $?(sudo x)",
                "echo $$(sudo x)",
                "echo a[;sudo x]",
                r"echo \;(sudo x)",
                r"echo \((sudo x)",
                r"echo a\ #b; sudo x",
                r"echo a\;#b; sudo x",
                "echo {- a}",
                "echo a { ls; }",
                "echo {a;sudo x}",
                "echo @(sudo x)",
                "echo a&# ; sudo x",
                "echo \"`echo \"a\"`\"",
                "diff <(ls a) b",
                r"eval 's\x75do x'",
                "echo a |#b",
            ][..],
        ),
        (
            "zsh",
            &[
                "echo \"fix!\" ; git push x",
                "echo a!'x'",
                "echo \"a!'\"",
                "echo \"!(echo\"",
                "=sudo x",
                "x==sudo",
                "echo =(sudo x)",
                "ls *(e:'sudo x':)",
                "ls <1-2>",
                r"ls \;(e:'sudo x':)",
                "echo $path[1]",
                "echo $x:u",
                "echo \"$x:u\"",
                "echo ${x:u}",
                "echo ${(e)x}",
                "echo $=x",
                "echo $~x",
                "echo $+x",
                "echo $#x",
            ],
        ),
        (
            "bash",
            &[
                "echo \"fix!\"",
                "echo a!'x'",
                "echo \"$(echo 'x!')\"",
                "echo ${ sudo x; }",
                "echo $[1]",
                "echo $\"a\"",
                "echo 'a",
                "echo \"a",
                "echo $(a",
                "a &| b",
                r"fish -c 's\x75do x'",
                "zsh -ic '# a; sudo x'",
                "echo a\\",
            ],
        ),
    ] {
        for line in lines {
            assert!(!read(Some(shell), line).is_sure, "{shell}: {line}");
        }
    }
}

#[test]
fn a_shell_that_red_does_not_know_is_always_a_doubt() {
    for shell in [
        None,
        Some(""),
        Some("tcsh"),
        Some("nu"),
        Some("busybox"),
        Some("fishy"),
    ] {
        assert!(!read(shell, "ls").is_sure, "{shell:?}");
        assert_eq!(read(shell, "ls").line, "ls");
    }
    for shell in ["zsh-5.9", "zsh5", "bash-5.3", "ksh93", "dash"] {
        assert!(read(Some(shell), "ls").is_sure, "{shell}");
    }
}

#[test]
fn a_line_built_to_take_long_is_a_doubt() {
    for shell in ALL {
        let long = format!("ls {}", "{".repeat(16 * 1024));
        assert!(!read(Some(shell), &long).is_sure, "{shell}");
    }
}

/// Real shells and harmless words. `HIT` shows where a line that Red is sure about, or its
/// reading, does something else than the line itself.
#[cfg(unix)]
#[test]
fn real_shells_agree() {
    let home = tempfile::tempdir().unwrap();
    let run = |shell: &str, line: &str| {
        let mut command = std::process::Command::new(shell);
        match shell {
            "fish" => command.arg("--no-config"),
            // As in Bash, `echo` leaves backslashes alone.
            "zsh" => command.args(["-f", "-o", "BSD_ECHO"]),
            _ => &mut command,
        };
        let output = command
            .args(["-c", line])
            .current_dir(home.path())
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    if run("bash", "echo").is_none() {
        return;
    }
    for line in [
        r"e\x63ho HIT",
        r"\145cho HIT",
        r"e\u0063ho HIT\x20 a",
        r"echo 'a\'b' c",
        r"echo 'a\\b'",
        r"echo a\ b\;c\$d",
        r#"echo "a\"b\\c""#,
        "echo a#b # c",
        "echo a | cat; echo b && echo c || echo d",
        "echo \"$(echo 'a b')\" $(echo c)",
        "echo 'it'\\''s'",
    ] {
        let reading = read(Some("fish"), line);
        if let Some(fish) = run("fish", line) {
            assert_eq!(run("bash", &reading.line).unwrap(), fish, "{line}");
        }
        let bash = run("bash", line).unwrap();
        assert_eq!(run("bash", &read(Some("bash"), line).line).unwrap(), bash);
        if read(Some("zsh"), line).is_sure {
            if let Some(zsh) = run("zsh", line) {
                assert_eq!(zsh, bash, "{line}");
            }
        }
    }
    for line in ["echo HIT; echo $?", "echo HIT; echo \"$$\" $$.log"] {
        if let Some(fish) = run("fish", line) {
            assert_eq!(fish, "", "{line}");
        }
    }
    for line in [
        r"$'\x65cho' HIT",
        r"echo $'a\'b\101\x42' c",
        r"echo $'a\'b\u0042' c",
        r"echo $'a\tb'",
    ] {
        // The Bash of macOS is too old for this one.
        if line.contains(r"\u") && run("bash", r"echo $'\u0042'").unwrap() != "B\n" {
            continue;
        }
        let read = read(Some("bash"), line).line;
        assert_eq!(run("bash", &read), run("bash", line), "{line}");
    }
}
