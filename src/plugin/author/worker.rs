use super::*;
use crate::plugin_contract::fixture::{Fixture, RunFixture};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, process::Stdio, time::Duration};

const LIMIT: u64 = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
/// How much longer a worker waits before it ends itself. Its parent normally ends it first.
const GRACE: Duration = Duration::from_secs(5);
/// Tells the worker after how many seconds to end itself.
const WORKER_LIMIT: &str = "RED_PLUGIN_WORKER";
/// The exit code of a worker that ended itself.
const OUT_OF_TIME: i32 = 124;

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Job {
    Agent {
        call: lua::Invocation,
    },
    Check,
    Test,
    Try {
        command: Option<String>,
        args: Value,
        fixture: Value,
    },
}

#[derive(Serialize, Deserialize)]
struct Input {
    path: String,
    job: Job,
}

fn read(path: &Path) -> Result<Value> {
    let f = fs::File::open(path)?;
    let size = f.metadata()?.len();
    let buf = crate::file_io::read_bounded_bytes(f, size, LIMIT)?
        .context("worker input or result exceeds 4 MiB")?;
    Ok(serde_json::from_slice(&buf)?)
}

pub(crate) async fn check_workspace(path: &Path, job: Job) -> Result<Value> {
    supervise(Input {
        path: absolute(path)?,
        job,
    })
    .await
}

async fn supervise(input: Input) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    let dir_path = dir.path().canonicalize()?;
    let request = dir_path.join("job.json");
    let result = dir_path.join("result.json");
    let bytes = serde_json::to_vec(&input)?;
    ensure!(bytes.len() as u64 <= LIMIT, "draft job exceeds 4 MiB");
    fs::write(&request, bytes)?;
    let workspace = dir_path.join("workspace");
    fs::create_dir(&workspace)?;
    let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
    cmd.env_clear()
        .current_dir(&workspace)
        .args(["plugin", "__worker"])
        .arg(&request)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&result)?)
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for var in [
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "TMPDIR",
        "TEMP",
        "TMP",
    ] {
        cmd.env(var, &dir_path);
    }
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", root);
    }
    cmd.env(WORKER_LIMIT, (TIMEOUT + GRACE).as_secs().to_string());
    let mut child = cmd.spawn().context("start fixture worker")?;
    let status = match tokio::time::timeout(TIMEOUT, child.wait()).await {
        Ok(status) => Some(status?),
        Err(_) => {
            child.kill().await?;
            None
        }
    };
    // If this process was held up, the worker can have ended itself first.
    let Some(status) = status.filter(|status| status.code() != Some(OUT_OF_TIME)) else {
        anyhow::bail!("plugin fixture exceeded its 15 second deadline")
    };
    ensure!(status.success(), "fixture worker exited unexpectedly");
    let res = read(&result)?;
    if let Some(e) = res.get("error").and_then(Value::as_str) {
        anyhow::bail!("{e}")
    }
    Ok(res)
}

/// Ends this process after `limit`, even if its parent is gone. A plain thread does it,
/// because a busy plugin can keep the async runtime from running anything else.
fn end_after(limit: Duration) -> Result<()> {
    std::thread::Builder::new()
        .name("plugin-worker-limit".into())
        .spawn(move || {
            std::thread::sleep(limit);
            std::process::exit(OUT_OF_TIME)
        })
        .context("start the worker's time limit")?;
    Ok(())
}

pub(crate) async fn worker(path: &Path, run_fixture: RunFixture) -> Result<()> {
    let limit = std::env::var(WORKER_LIMIT)
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .context("use red plugin check, test or try")?;
    end_after(Duration::from_secs(limit))?;
    let input = serde_json::from_value(read(path)?)?;
    // The editor and Lua callbacks can exhaust the Windows executable's 1 MiB
    // main stack. Build and poll the fixture on a Tokio thread in this child.
    let res = tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current().block_on(run(input, run_fixture))
    })
    .await?;
    let out = match res {
        Ok(v) => v,
        Err(err) => json!({"error":format!("{err:#}")}),
    };
    println!("{out}");
    Ok(())
}

async fn run(Input { path, job }: Input, run_fixture: RunFixture) -> Result<Value> {
    if let Job::Agent { call } = job {
        return call.run();
    }
    let p = Package::load(&path)?;
    let vm = lua::Plugin::prepare(&p.id, &p.path, &p.source)?;
    if let Some(m) = &p.manifest {
        vm.validate_manifest(m)?;
    }
    match job {
        Job::Agent { .. } => unreachable!(),
        Job::Check => {
            vm.validate_sources()?;
            let mut report = vm.describe();
            report["entry"] = json!(p.path);
            let mut tests = Vec::new();
            for (file, src) in p.tests()? {
                let v = lua::Plugin::prepare_test(&p.id, &p.path, &file, &src)?;
                v.validate_sources()?;
                tests.push(json!({"source":file,"names":v.describe()["tests"]}));
            }
            report["test_files"] = json!(tests);
            Ok(report)
        }
        Job::Test => {
            vm.validate_sources()?;
            let mut passed = vm.run_tests(&p.path, &p.source, run_fixture).await?;
            for (file, src) in p.tests()? {
                let v = lua::Plugin::prepare_test(&p.id, &p.path, &file, &src)?;
                v.validate_sources()?;
                passed.extend(v.run_tests(&p.path, &p.source, run_fixture).await?);
            }
            ensure!(
                !passed.is_empty(),
                "no red.test declarations found. Add a test under tests/ or next to the command"
            );
            Ok(json!({"id":p.id,"passed":passed.len(),"tests":passed}))
        }
        Job::Try {
            command,
            args,
            fixture,
        } => {
            let mut input: Fixture = serde_json::from_value(fixture)?;
            if command.is_some() {
                input.command = command;
            }
            if !args.is_null() {
                input.args = args;
            }
            drop(vm);
            run_fixture(&p.id, &p.path, &p.source, input).await
        }
    }
}
