//! Input contract for an authoring fixture. The worker supplies a plugin
//! and the editor implements the driver that executes its scripted steps.
use serde::Deserialize;
use serde_json::Value;

pub(crate) type RunFixture =
    for<'a> fn(
        &'a str,
        &'a str,
        &'a str,
        Fixture,
    ) -> futures::future::LocalBoxFuture<'a, anyhow::Result<Value>>;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Fixture {
    pub buffers: Vec<InputBuffer>,
    pub command: Option<String>,
    pub args: Value,
    pub steps: Vec<Step>,
    pub defer: Vec<String>,
    pub processes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InputBuffer {
    pub name: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Step {
    Process {
        process: String,
        value: Value,
    },
    Key {
        key: String,
    },
    Command {
        command: String,
        #[serde(default)]
        args: Value,
    },
    Event {
        event: String,
        #[serde(default)]
        payload: Value,
    },
    Reply {
        reply: String,
        index: Option<usize>,
        value: Value,
    },
    Advance {
        advance_ms: u64,
    },
    Reload {
        reload: bool,
    },
}
