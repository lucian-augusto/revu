//! Implementations of the outbound ports: one agent per folder, git for the
//! reviewer's local clone, and what running an agent's program takes, whichever
//! it is (`process`, `workdir`).

pub mod claude_code;
pub mod git;
mod process;
mod workdir;

pub use process::Limits;
