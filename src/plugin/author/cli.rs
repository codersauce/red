use super::*;
use clap::{Args, Subcommand};
use serde_json::{json, Value};

#[derive(Debug, Subcommand)]
pub enum AuthorCommand {
    /// Create a Lua package with an executable example and tests.
    New {
        path: PathBuf,
        /// command, picker, edit, debounce, process, model, or agent.
        #[arg(long, default_value = "command")]
        template: String,
        #[arg(long)]
        json: bool,
    },
    /// Check a package, loose .lua file or @bundled_name and list declarations.
    Check(Source),
    /// Run red.test scenarios in a supervised, disposable editor.
    Test(Source),
    /// Try a command in a disposable editor. Report the final screen and state.
    Try {
        path: PathBuf,
        command: Option<String>,
        /// Arguments in NAME=VALUE form.
        values: Vec<String>,
        /// Typed JSON argument object.
        #[arg(long, conflicts_with = "values")]
        args: Option<String>,
        /// JSON fixture with initial buffers and steps.
        #[arg(long)]
        fixture: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Discover the Lua bindings shipped with this binary.
    Api {
        #[command(subcommand)]
        command: Api,
        #[arg(long, global = true)]
        json: bool,
    },
    /// Print a runnable template, its tests, or a bundled source (e.g. @fidget).
    Example {
        name: Option<String>,
        #[arg(long)]
        test: bool,
    },
    /// Locate or export LuaLS declarations.
    Sdk {
        #[command(subcommand)]
        command: Sdk,
    },
    /// Read a version-matched guide or manage agent skill launchers.
    Skill {
        #[command(subcommand)]
        command: Skill,
    },
    #[command(hide = true, name = "__worker")]
    Worker { input: PathBuf },
}

#[derive(Debug, Args)]
pub struct Source {
    #[arg(default_value = ".")]
    path: PathBuf,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
pub enum Api {
    List,
    /// Find event names and their common payload fields.
    Events {
        query: Option<String>,
    },
    /// Look up a capability by intent or Husk action name.
    Search {
        query: String,
    },
    /// Inspect a Lua symbol or the replacement for a Husk action.
    Describe {
        symbol: String,
        #[arg(long)]
        example: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum Sdk {
    /// Print the path to this build's LuaLS library directory.
    Path,
    /// Write a fresh LuaLS library to PATH/.red-sdk/red.lua.
    Export {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    Print,
}

#[derive(Debug, Subcommand)]
pub enum Skill {
    Show {
        name: String,
    },
    Setup {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    Status {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    Remove {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

fn describe(name: &str, example: bool) -> Result<Value> {
    if let Some(event) = catalog::describe_event(name) {
        return Ok(event);
    }
    let s = catalog::lookup(name)?;
    let mut report = serde_json::to_value(s)?;
    report["signature"] = json!(s.signature());
    if example {
        if let Some(t) = s.recipe {
            report["example"] = json!(templates::find(t)?.code)
        } else {
            // Prefer a short production call site from the bundled source.
            let needle = format!(".{}(", s.symbol);
            for (file, source) in assets::lua_sources() {
                let lines = source.lines().collect::<Vec<_>>();
                if let Some(i) = lines.iter().position(|line| line.contains(&needle)) {
                    report["example"] =
                        json!(lines[i.saturating_sub(2)..lines.len().min(i + 5)].join("\n"));
                    report["source"] = json!(format!("{}:{}", file.display(), i + 1));
                    break;
                }
            }
        }
    }
    Ok(report)
}

async fn dispatch(cmd: &AuthorCommand) -> Result<Value> {
    Ok(match cmd {
        AuthorCommand::Api { command, .. } => match command {
            Api::List => json!(catalog::catalog()),
            Api::Events { query } => catalog::events(query.as_deref().unwrap_or_default()),
            Api::Search { query } => json!(catalog::search(query)),
            Api::Describe { symbol, example } => describe(symbol, *example)?,
        },
        AuthorCommand::Example { name: None, .. } => json!(templates::TEMPLATES
            .iter()
            .map(|t| t.name)
            .collect::<Vec<_>>()),
        AuthorCommand::Example {
            name: Some(n),
            test,
        } => {
            if let Some(name) = n.strip_prefix('@') {
                if let Some((base, module)) = name.split_once('/') {
                    let _ = bundled(base)?;
                    let file = format!("{base}/{}.lua", module.trim_end_matches(".lua"));
                    let path = assets::bundled_plugin_specifier(&file)
                        .context("unknown bundled module")?;
                    return Ok(json!(assets::bundled_plugin_contents(&path)));
                }
                let p = bundled(name)?;
                if *test {
                    json!(assets::lua_tests(name)
                        .into_iter()
                        .map(|(_, code)| code)
                        .collect::<Vec<_>>()
                        .join("\n"))
                } else {
                    json!(assets::bundled_plugin_contents(&p))
                }
            } else {
                let template = templates::find(n)?;
                json!(if *test { template.test } else { template.code })
            }
        }
        AuthorCommand::New { path, template, .. } => templates::create(path, template)?,
        AuthorCommand::Check(s) => check_workspace(&s.path, Job::Check).await?,
        AuthorCommand::Test(s) => check_workspace(&s.path, Job::Test).await?,
        AuthorCommand::Try {
            path,
            command,
            values,
            args,
            fixture,
            ..
        } => {
            let fixture = if let Some(path) = fixture {
                serde_json::from_reader(std::fs::File::open(path)?)?
            } else {
                json!({})
            };
            let args = match args {
                Some(args) => serde_json::from_str(args).context("--args needs a JSON object")?,
                None if !values.is_empty() => json!(values.join(" ")),
                _ => Value::Null,
            };
            check_workspace(
                path,
                Job::Try {
                    command: command.clone(),
                    args,
                    fixture,
                },
            )
            .await?
        }
        AuthorCommand::Skill { command } => match command {
            Skill::Show { name } => json!(skills::show(name)?),
            Skill::Setup { dir } => skills::manage(skills::Operation::Setup, dir)?,
            Skill::Status { dir } => skills::manage(skills::Operation::Status, dir)?,
            Skill::Remove { dir } => skills::manage(skills::Operation::Remove, dir)?,
        },
        AuthorCommand::Sdk { command } => match command {
            Sdk::Print => json!(catalog::declarations()),
            Sdk::Path => json!(catalog::sdk_path()?),
            Sdk::Export { path } => {
                let dir = path.join(".red-sdk");
                std::fs::create_dir_all(&dir)?;
                let tmp = tempfile::NamedTempFile::new_in(&dir)?;
                std::fs::write(tmp.path(), catalog::declarations())?;
                tmp.persist(dir.join("red.lua"))?;
                json!(dir)
            }
        },
        AuthorCommand::Worker { .. } => unreachable!(),
    })
}

fn message(data: &Value) -> String {
    if let Some(s) = data.as_str() {
        return s.trim_end().to_string();
    }
    if let Some(symbols) = data.as_array() {
        return symbols
            .iter()
            .map(|s| {
                if let Some(name) = s.get("symbol").and_then(Value::as_str) {
                    format!(
                        "{name:<36} {}",
                        s["description"].as_str().unwrap_or_default()
                    )
                } else if let Some(s) = s.as_str() {
                    s.to_owned()
                } else {
                    s.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(signature) = data["signature"].as_str() {
        let mut s = format!(
            "{signature}\n{}\nPhase: {}",
            data["description"].as_str().unwrap_or_default(),
            data["phase"].as_str().unwrap_or_default()
        );
        if data["suspends"] == true {
            s.push_str(" · suspends the current handler");
        }
        if data["callback"] == true {
            s.push_str("\nA trailing function receives (payload, request_id); the call returns its request ID.");
        }
        if let Some(p) = data["permission"].as_str() {
            s.push_str(&format!("\nRequires {p}"));
        }
        if let Some(example) = data["example"].as_str() {
            s.push_str("\n\n");
            s.push_str(example);
        }
        return s;
    }
    if let Some(n) = data["passed"].as_u64() {
        let mut s = String::new();
        for t in data["tests"].as_array().unwrap() {
            s.push_str(&format!("✓ {}\n", t.as_str().unwrap()));
        }
        s.push_str(&format!("{n} passed"));
        return s;
    }
    if let Some(next) = data["next"].as_str() {
        return format!("Created {}\nRun {next}", data["path"].as_str().unwrap());
    }
    serde_json::to_string_pretty(data).unwrap()
}

pub async fn run(cmd: &AuthorCommand) -> Result<()> {
    if let AuthorCommand::Worker { input } = cmd {
        return worker::worker(input).await;
    }
    let machine = match cmd {
        AuthorCommand::Test(s) | AuthorCommand::Check(s) => s.json,
        AuthorCommand::New { json, .. }
        | AuthorCommand::Try { json, .. }
        | AuthorCommand::Api { json, .. } => *json,
        _ => false,
    };
    let outcome = dispatch(cmd).await;
    if machine {
        let mut report = json!({"schema_version":1,"red_version":env!("CARGO_PKG_VERSION"),"host_api":crate::plugin::RED_HOST_API_VERSION,"lua":"5.5","ok":outcome.is_ok()});
        match &outcome {
            Ok(v) => report["data"] = v.clone(),
            Err(e) => report["diagnostic"] = diagnostic(&format!("{e:#}")),
        }
        crate::cli_style::print_line(&report.to_string());
        outcome.map(drop)
    } else {
        crate::cli_style::print_line(&message(&outcome?));
        Ok(())
    }
}

fn diagnostic(error: &str) -> Value {
    let pattern = regex::Regex::new(r"([^\n]+?\.lua):(\d+):(?:(\d+):)?").unwrap();
    let mut d = json!({"code":"plugin_check_failed","message":error});
    if let Some(parts) = pattern.captures(error) {
        d["path"] = json!(parts[1].rsplit(": ").next().unwrap());
        d["line"] = json!(parts[2].parse::<usize>().ok());
        if let Some(col) = parts.get(3) {
            d["column"] = json!(col.as_str().parse::<usize>().ok());
        }
    }
    d
}
