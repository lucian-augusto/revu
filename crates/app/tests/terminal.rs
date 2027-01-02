//! The `revu` program in a terminal of its own, which `script` makes.
//! Offline, and with a made-up token.
#![cfg(unix)]

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Enough for a busy machine.
const PATIENCE: Duration = Duration::from_secs(30);

/// Leaves the screen that programs such as revu take over.
const SCREEN_GIVEN_BACK: &str = "\x1b[?1049l";

/// revu, showing its list. Its terminal is closed when this is dropped.
struct Terminal {
    script: Child,
    shown: Receiver<String>,
    screen: String,
    home: tempfile::TempDir,
}

impl Terminal {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        // The shell outlives its terminal, to tell how revu ended.
        let run = home.path().join("run");
        let here = home.path().display();
        let revu = env!("CARGO_BIN_EXE_revu");
        let lines = format!(
            "trap : HUP\n\
             stty rows 24 cols 80\n\
             sh -c 'echo $$ > \"$0\"; exec \"$1\"' '{here}/pid' '{revu}'\n\
             echo $? > '{here}/status'\n"
        );
        fs::write(&run, lines).unwrap();
        let mut script = Command::new("script");
        if cfg!(target_os = "linux") {
            // `exec`, or a shell in between dies and passes the signal on.
            let run = format!("exec sh '{}'", run.display());
            script.args(["-qec", &run, "/dev/null"]);
        } else {
            script.args(["-q", "/dev/null", "sh"]).arg(&run);
        }
        let mut script = script
            .env("SHELL", "/bin/sh")
            .env("TERM", "xterm")
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("GITHUB_TOKEN", "made-up")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("`script`, which makes a terminal");
        let mut output = script.stdout.take().unwrap();
        let (tx, shown) = mpsc::channel();
        std::thread::spawn(move || {
            let mut some = [0; 4096];
            while let Ok(n @ 1..) = output.read(&mut some) {
                let _ = tx.send(String::from_utf8_lossy(&some[..n]).into_owned());
            }
        });
        let mut terminal = Self {
            script,
            shown,
            screen: String::new(),
            home,
        };
        terminal.wait_for("requested");
        // By then it watches for the terminal closing.
        sleep(Duration::from_millis(500));
        terminal
    }

    fn wait_for(&mut self, text: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.screen.contains(text) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.shown.recv_timeout(left) {
                Ok(more) => self.screen.push_str(&more),
                Err(_) => panic!("{text:?} isn't shown: {:?}", self.screen),
            }
        }
    }

    fn close(&mut self) {
        let _ = self.script.kill();
        let _ = self.script.wait();
    }

    /// SIGHUP, to revu alone.
    fn hang_up(&self) {
        let pid = fs::read_to_string(self.home.path().join("pid")).unwrap();
        let mut kill = Command::new("kill");
        assert!(kill.args(["-HUP", pid.trim()]).status().unwrap().success());
    }

    /// revu's exit code, as its shell tells it: 128 and more if a signal
    /// ended it, 101 if it panicked.
    fn ended(&self) -> i32 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let said = fs::read_to_string(self.home.path().join("status"));
            if let Ok(code) = said.unwrap_or_default().trim().parse() {
                return code;
            }
            assert!(Instant::now() < deadline, "revu still runs");
            sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        let home = self.home.path();
        let places: [PathBuf; 2] = [home.join("cache"), home.join("Library/Caches")];
        let logs = places.map(|place| fs::read_to_string(place.join("revu/revu.log")));
        logs.into_iter().flatten().collect()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.close();
    }
}

// Each ends with revu's own return, so what it holds is let go: the agent
// that runs, and the conversations on disk.

#[test]
fn told_to_hang_up_it_gives_the_terminal_back_and_ends() {
    let mut terminal = Terminal::open();
    terminal.hang_up();
    assert_eq!(terminal.ended(), 0);
    terminal.wait_for(SCREEN_GIVEN_BACK);
}

#[test]
fn a_closed_terminal_ends_it_without_a_crash() {
    // Its shell keeps the signal to itself, so revu only finds the terminal
    // gone, which is an error.
    let mut terminal = Terminal::open();
    terminal.close();
    assert_eq!(terminal.ended(), 1);
    let log = terminal.log();
    assert!(log.contains("could not restore the terminal"), "{log}");
}

#[test]
fn told_to_hang_up_as_its_terminal_closes_it_ends_without_a_crash() {
    // What most shells do. revu may notice either first.
    let mut terminal = Terminal::open();
    terminal.hang_up();
    terminal.close();
    let code = terminal.ended();
    assert!(matches!(code, 0 | 1), "{code}");
}
