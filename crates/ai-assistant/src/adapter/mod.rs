//! Implementations of the outbound ports: one agent per folder, git for the
//! reviewer's local clone, and what running an agent's program takes, whichever
//! it is (`process`, `project_files`, `workdir`).

pub mod claude_code;
#[cfg(all(test, unix))]
mod fake;
pub mod git;
mod process;
pub mod project_files;
mod workdir;

pub use process::Limits;
