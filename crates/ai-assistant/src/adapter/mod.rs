//! Implementations of the outbound ports: one agent per folder, git for the
//! reviewer's local clone, and what agents' adapters share (`workdir`).

pub mod claude_code;
#[cfg(all(test, unix))]
mod fake;
pub mod git;
mod workdir;
