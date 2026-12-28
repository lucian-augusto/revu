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

/// The parsers of text from outside revu, for the fuzz targets in `fuzz/`:
/// private otherwise, so only built with the `fuzzing` feature.
#[cfg(feature = "fuzzing")]
pub mod fuzzing {
    use revu_kernel::{PullRequestRef, WebUrl};

    /// The config file's text.
    pub fn parse_config(text: &str) -> anyhow::Result<crate::config::Config> {
        crate::config::parse(text)
    }

    /// What's typed or pasted in the PR list's "open a pull request" box.
    pub fn parse_open_box(text: &str) -> Result<(PullRequestRef, WebUrl), String> {
        crate::tui::parse_open_box(text)
    }

    /// A description or comment, rendered as Markdown or as written
    /// (`raw`), as the screen rows it draws at `width` columns, behind
    /// `indent` and the gutter.
    pub fn markdown_rows(text: &str, indent: &str, width: usize, raw: bool) -> Vec<String> {
        use crate::tui::markdown::{View, blocks, rows};
        let view = if raw { View::Raw } else { View::Rendered };
        blocks(text, view)
            .iter()
            .flat_map(|block| rows(indent, block, width))
            .map(|row| row.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }
}
