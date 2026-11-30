//! Contract checks for dependency direction. Run with --nocapture to print the graphs.

use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
};

type Graph = BTreeMap<String, BTreeSet<String>>;

fn print_graph(graph: &Graph) {
    for (source, targets) in graph {
        println!(
            "{source} -> {}",
            targets.iter().cloned().collect::<Vec<_>>().join(", ")
        );
    }
}

fn dependencies<'a>(graph: &'a Graph, source: &'a str) -> BTreeSet<&'a str> {
    let mut visited = BTreeSet::new();
    let mut pending = vec![source];
    while let Some(module) = pending.pop() {
        for target in &graph[module] {
            if visited.insert(target.as_str()) {
                pending.push(target);
            }
        }
    }
    visited
}

/// Include optional and target-specific declaration edges. Development dependencies
/// serve tests and examples, which can legitimately depend on the host for fixtures.
fn workspace_graph() -> Graph {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1", "--no-deps"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let names: BTreeSet<_> = packages
        .iter()
        .map(|package| package["name"].as_str().unwrap())
        .collect();
    packages
        .iter()
        .map(|package| {
            let name = package["name"].as_str().unwrap().to_owned();
            let targets = package["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|dep| dep["kind"] != "dev")
                .map(|dep| dep["name"].as_str().unwrap())
                .filter(|name| names.contains(name))
                .map(str::to_owned)
                .collect();
            (name, targets)
        })
        .collect()
}

#[test]
fn workspace_dependencies_preserve_standalone_boundaries() {
    let graph = workspace_graph();
    print_graph(&graph);
    for name in graph.keys() {
        let targets = dependencies(&graph, name);
        assert!(!targets.contains(name.as_str()), "cycle through {name}");
        if name == "husk" || name.starts_with("husk-") {
            assert!(
                !targets.contains("red") && !targets.contains("red-workspace-search"),
                "{name} reaches an editor package"
            );
        }
    }

    assert!(graph["red"].contains("husk"));
    assert!(
        !graph["red"].contains("husk-runtime"),
        "Red embeds plugins through the public Husk facade"
    );

    for name in ["husk-analysis", "husk-lsp"] {
        let targets = dependencies(&graph, name);
        for execution in ["husk-runtime", "husk-hir"] {
            assert!(!targets.contains(execution), "{name} reaches {execution}");
        }
    }
    assert!(!dependencies(&graph, "husk-analysis").contains("husk-wasm"));
    assert!(!dependencies(&graph, "red-workspace-search").contains("red"));
}

#[path = "architecture/modules.rs"]
mod modules;

#[test]
fn production_library_dependencies_are_acyclic() {
    let graph = modules::library_graph();
    print_graph(&graph);
    for owner in graph.keys() {
        let targets = dependencies(&graph, owner);
        if targets.contains(owner.as_str()) {
            let cycle: Vec<_> = targets
                .iter()
                .filter(|module| dependencies(&graph, module).contains(owner.as_str()))
                .collect();
            panic!("circular dependencies between {cycle:?}");
        }
    }
    for domain in [
        "action",
        "agent_tools",
        "buffer",
        "config",
        "editing",
        "grammar",
        "highlighter",
        "inline_context",
        "lsp",
        "plugin_contract",
        "session_ipc",
        "undo",
        "window",
        "workspace_access",
    ] {
        let targets = dependencies(&graph, domain);
        for host in ["editor", "headless", "plugin", "ui"] {
            assert!(!targets.contains(host), "{domain} reaches its host {host}");
        }
    }
    assert!(!dependencies(&graph, "ui").contains("plugin"));
}
