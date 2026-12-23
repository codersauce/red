//! Human and machine interfaces for pack tools. Inspection is offline by default.

use std::{
    io::{self, BufRead, IsTerminal as _, Write as _},
    path::Path,
};

use anyhow::Context as _;
use red::{
    cli::LanguageToolsArgs,
    config::Config,
    language_tools::{self, Change, Tool},
    plugin::package::{Approval, InstalledPlugin, PackageReview, PluginPackageManager},
};

pub(super) fn interactive() -> bool {
    std::env::var_os("CI").is_none()
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
}

fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}

/// Only `y` or `yes` agrees. Enter and end of input decline.
fn confirm(question: &str, input: &mut impl BufRead) -> io::Result<bool> {
    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut reply = String::new();
    input.read_line(&mut reply)?;
    let reply = reply.trim();
    Ok(reply.eq_ignore_ascii_case("y") || reply.eq_ignore_ascii_case("yes"))
}

pub(super) fn activate(
    manager: &PluginPackageManager,
    review: PackageReview,
    approve: bool,
    skip: bool,
) -> anyhow::Result<InstalledPlugin> {
    let mut trust = false;
    let mut declined = Vec::new();
    if review.grammar_count > 0 {
        eprintln!("{} from {}", review.title(), review.source().escape_debug());
        match review.approval(approve, skip) {
            Approval::Grant => {
                trust = true;
                eprintln!(
                    "{} Use --no-trust-native-grammars to skip approval.",
                    review.approval_notice()
                );
            }
            Approval::Skip => eprintln!("No new native grammar approvals."),
            Approval::Ask => {
                eprintln!(
                    "{}\nThis pack is not from Red's official catalog. Approve only code you trust: it can do anything your user account can.",
                    review.approval_notice()
                );
                trust = confirm("Approve its native code?", &mut io::stdin().lock())?;
                if !trust {
                    declined = review.grammar_languages();
                }
            }
        }
    }
    let installed = manager.activate_review(review, trust)?;
    if !declined.is_empty() {
        eprintln!("Native code left inactive. To approve it later, run:");
        for language in declined {
            eprintln!("  red language trust {}", printable(&language));
        }
    }
    if installed.has_languages && installed.enabled {
        // Tool discovery must not turn a successful package install into a failure.
        match inspect(&[], None) {
            Ok(tools) => {
                for tool in tools.iter().filter(|t| t.package == installed.id.as_str()) {
                    eprintln!(
                        "{} · red language tools {} --role {}",
                        printable(&tool.summary()),
                        tool.language,
                        tool.role
                    );
                }
            }
            Err(error) => eprintln!("Could not inspect optional tools: {error}"),
        }
    }
    Ok(installed)
}

fn inspect(overrides: &[String], file: Option<&Path>) -> anyhow::Result<Vec<Tool>> {
    let dir = Config::config_dir();
    let mut loaded = Config::load_user_file(&Config::path("config.toml"), overrides)?;
    red::language::finalize_language_configuration(&mut loaded, &dir)?;
    language_tools::inspect_scoped(&dir, &loaded.config, file)
}

fn mutation<'a>(
    args: &LanguageToolsArgs,
    reports: &'a [Tool],
) -> anyhow::Result<Option<(&'a Tool, Change)>> {
    if !args.install
        && !args.update
        && args.profile.is_none()
        && args.locate.is_none()
        && !args.rollback
        && !args.forget
    {
        return Ok(None);
    }
    let [tool] = reports else {
        anyhow::bail!("Select one installed tool with LANGUAGE and --role lsp or --role formatter");
    };
    let action = if args.forget {
        Change::Forget
    } else if args.rollback {
        Change::Rollback
    } else if let Some(path) = &args.locate {
        Change::Locate(path.clone())
    } else if args.profile.is_some() || !tool.profiles.is_empty() {
        let name = args
            .profile
            .as_ref()
            .or(tool.active_profile.as_ref())
            .context("Choose an LSP profile with --profile NAME")?;
        let profile = tool
            .profiles
            .iter()
            .find(|p| &p.name == name)
            .with_context(|| {
                format!(
                    "Unknown profile {name:?}. List profiles with red language tools {}.",
                    tool.language
                )
            })?;
        let optional = if args.optional.is_empty() && !args.no_optional {
            profile.enabled.clone()
        } else {
            args.optional.clone()
        };
        Change::Profile {
            name: name.clone(),
            optional,
            update: args.update,
            latest: args.latest_compatible,
        }
    } else {
        Change::Install {
            latest: args.latest_compatible,
        }
    };
    Ok(Some((tool, action)))
}

pub(super) async fn run(args: &LanguageToolsArgs, overrides: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(
        args.profile.is_none() || args.role.as_deref() != Some("formatter"),
        "--profile selects the language server. Use --role formatter to change its formatter independently."
    );
    let reports = || -> anyhow::Result<Vec<Tool>> {
        let mut tools = inspect(overrides, args.file.as_deref())?;
        tools.retain(|tool| {
            (args.profile.is_none() || tool.role == "lsp")
                && args.language.as_ref().is_none_or(|id| id == &tool.language)
                && args.role.as_ref().is_none_or(|role| role == &tool.role)
        });
        Ok(tools)
    };
    let mut tools = reports()?;
    if let Some((tool, action)) = mutation(args, &tools)? {
        let summary = if matches!(action, Change::Profile { .. }) {
            tool.profile_review(&action)?
        } else {
            tool.change_summary(&action)
                .with_context(|| format!("Action unavailable. {}", tool.summary()))?
        };
        eprintln!("{}", printable(&summary));
        if !args.yes {
            anyhow::ensure!(
                interactive(),
                "Review the change and pass --yes for non-interactive use"
            );
            anyhow::ensure!(
                confirm("Apply this change?", &mut io::stdin().lock())?,
                "Cancelled"
            );
        }
        tokio::select! {
            result = language_tools::change(tool, action) => result?,
            _ = tokio::signal::ctrl_c() => anyhow::bail!("Cancelled"),
        }
        tools = reports()?;
    }
    if args.check_updates {
        for tool in &mut tools {
            if let Err(error) = language_tools::check_updates(tool).await {
                eprintln!(
                    "{}: {}",
                    printable(&tool.command),
                    printable(&error.to_string())
                );
            }
        }
    }
    if args.json {
        println!("{}", serde_json::to_string(&tools)?);
    } else if tools.is_empty() {
        println!("No language pack tools selected.");
    } else {
        for tool in tools {
            println!("{}", printable(&tool.summary()));
            if let Some(instructions) = &tool.instructions {
                println!("{}", printable(instructions));
            }
            for profile in &tool.profiles {
                let marker = if Some(&profile.name) == tool.active_profile.as_ref() {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{marker} --profile {} · {}",
                    printable(&profile.name),
                    printable(&profile.summary())
                );
                for id in &profile.optional {
                    let state = if profile.enabled.contains(id) {
                        "enabled"
                    } else {
                        "optional"
                    };
                    println!("    --optional {} · {state}", printable(id));
                }
            }
            for path in &tool.candidates {
                println!("  --locate {}", path.display().to_string().escape_debug());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::confirm;

    #[test]
    fn only_an_explicit_yes_confirms() {
        for reply in ["y\n", "Y\n", " yes \r\n"] {
            assert!(confirm("Continue?", &mut reply.as_bytes()).unwrap());
        }
        for reply in ["", "\n", "n\n", "yep\n", "sure\n"] {
            assert!(!confirm("Continue?", &mut reply.as_bytes()).unwrap());
        }
    }
}
