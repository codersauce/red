//! Language Server Protocol support for Husk.

mod dependencies;
mod protocol;
mod server;
mod uri;

pub use husk_analysis::LanguageHost;
pub use server::{ServerOptions, run_stdio, run_stdio_with_host};
