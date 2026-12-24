//! The terminal's title while revu runs: the old one is saved on the
//! terminal's title stack and given back on the way out.

use std::fmt;
use std::io::{self, stdout};

use crossterm::terminal::SetTitle;
use crossterm::{Command, execute};

/// The title revu shows.
const TITLE: &str = "revu";

/// Save the title on the terminal's stack (XTWINOPS 22).
struct PushTitle;

impl Command for PushTitle {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[22;0t")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Give back the title saved by [`PushTitle`] (XTWINOPS 23).
struct PopTitle;

impl Command for PopTitle {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[23;0t")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Save the terminal's title, then show revu's.
pub fn set() -> io::Result<()> {
    execute!(stdout(), PushTitle, SetTitle(TITLE))
}

/// Give the terminal its old title back.
pub fn restore() -> io::Result<()> {
    execute!(stdout(), PopTitle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_saves_the_title_on_the_stack() {
        let mut out = String::new();
        PushTitle.write_ansi(&mut out).unwrap();
        assert_eq!(out, "\x1b[22;0t");
    }

    #[test]
    fn pop_gives_the_saved_title_back() {
        let mut out = String::new();
        PopTitle.write_ansi(&mut out).unwrap();
        assert_eq!(out, "\x1b[23;0t");
    }
}
