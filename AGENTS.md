# Working on Red

Red is a keyboard-first editor. Keep the user's place and unsaved work intact
when an agent edits a file. See [Agent workflow](docs/AGENT_WORKFLOW.md).

- Create a new worktree with `wt` for new features unless the user asks otherwise.
- Before pushing Rust changes, run
  `cargo clippy --all-targets --all-features -- -D warnings` and fix all findings.
- Before creating, editing, or marking a PR ready, follow
  [good-pr](.agents/skills/good-pr/SKILL.md) over generic defaults.
  Use drafts or title prefixes such as `[codex]` only when requested.

## Confirmation dialogs

- Use `ui::Confirmation` for decisions, including setup, trust and plugin prompts.
  Extend the shared dialog and `ActionBar` when a new layout is needed.
- Pass plain message text and action labels. Declare shortcuts separately so
  keyboard input, mouse targets and shortcut help agree. Let the dialog own
  padding, the divider, wrapping and bold, theme-aware keys.
- Preserve safe defaults, cancellation and any arming delay. Test the rendered
  key and label styles, narrow layouts and the action each input actually takes.

## Plugin compatibility

Before changing `RED_HOST_API_VERSION`, check the latest Red release and its
host API. Preserve shipped contracts. Use one pending version and one change
manifest entry for all additions in a release train. Open another version only
for the next train or a separately shipped compatibility boundary.

Keep plugin manifests, protocol docs, the canonical schema, compatibility tests
and examples aligned with the earliest API version that supports what they use.
