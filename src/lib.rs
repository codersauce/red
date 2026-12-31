//! Core library for Red's terminal editor, embedded plugin runtime, and persistent services.
//!
//! The interactive binary in `main.rs` assembles these modules, while this crate owns
//! the reusable state machines behind editing, rendering, language servers, plugins,
//! live agent editing, recovery, and detachable sessions. Most state is coordinated by
//! [`editor::Editor`] on one async task. Background processes and blocking persistence
//! work communicate with that owner through bounded channels or explicit join handles.
//!
//! Red currently exports a broad implementation-facing surface so the binary and
//! integration harnesses can share the same code. Visibility does not by itself promise
//! that every module is a stable third-party API; versioned compatibility commitments
//! are called out explicitly at boundaries such as the plugin host protocol.

#![recursion_limit = "256"]

mod action;
pub mod agent_backend;
pub mod agent_check;
pub mod agent_conversation;
mod agent_images;
mod agent_provider;
pub mod agent_tools;
pub mod assets;
pub mod buffer;
mod claude;
pub mod cli;
pub mod cli_style;
pub mod clipboard;
#[doc(hidden)]
pub mod codex;
pub mod color;
pub mod command;
mod command_completion;
pub mod command_palette;
mod comment;
pub mod config;
pub mod copilot;
mod diff_ranges;
pub mod dispatcher;
mod download;
pub mod editing;
mod editing_model;
pub mod editor;
mod embedded_terminal;
pub mod explore;
mod file_io;
pub mod formatter;
mod framing;
mod git_scope;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc;
mod grammar;
mod guide;
pub mod headless;
pub mod highlighter;
pub(crate) mod images;
mod indent;
pub mod inline_assist;
pub mod inline_context;
pub mod inline_history;
pub mod keyboard;
pub mod language;
pub mod language_tools;
mod learn;
mod local_paths;
mod local_walk;
pub mod logger;
pub mod lsp;
pub mod markdown_fence;
pub mod markdown_outline;
pub mod matchit;
mod mermaid;
pub mod notification;
mod omp;
pub mod onboarding;
mod perf;
pub mod plugin;
mod plugin_contract;
pub mod preferences;
mod private_storage;
mod publication;
pub mod recovered_panic;
mod rustup;
mod self_check;
pub mod session;
mod session_ipc;
pub mod splash;
pub mod startup;
pub mod sync;
pub mod syntax_indent;
pub mod tab_stops;
pub mod terminal_input;
pub mod terminal_output;
#[doc(hidden)]
pub mod termination;
pub mod text_layout;
mod text_position;
mod textobjects;
pub mod theme;
pub mod tutorial;
pub mod ui;
pub mod undo;
pub mod unicode_utils;
pub mod update;
pub mod utils;
pub mod whats_new;
pub mod window;
mod window_types;
mod workspace_access;
mod workspace_paths;

#[cfg(all(test, unix))]
mod test_program;

// Test utilities for integration tests
#[doc(hidden)]
pub mod test_utils;

#[doc(hidden)]
pub use editor::plugin_fixture::run_plugin_worker;
pub use logger::{Logger, LOGGER};
pub use lsp::{LspManager, RealLspClient};
#[doc(hidden)]
pub use self_check::{
    run as run_self_check, run_with_typecheck as run_self_check_with_typecheck, SelfCheckReport,
    TerminalStatus,
};
