//! revu: review GitHub pull requests from your terminal.
//!
//! This crate is the composition root: it builds the adapters, injects them
//! into the feature services ([`bootstrap`]) and runs the TUI ([`tui`]).
//! It's a library so the app can be driven whole from tests
//! (`crates/app-tests`); the `revu` binary only reads the command line and
//! calls it.

pub mod bootstrap;
pub mod cli;
pub mod config;
mod context;
pub mod logging;
mod target;
pub mod tui;
