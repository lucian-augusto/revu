//! Implementations of the outbound ports: one agent per folder, git for the
//! reviewer's local clone, and what agents' adapters share (`project_files`,
//! `workdir`).

pub mod claude_code;
pub mod git;
pub mod project_files;
mod workdir;
