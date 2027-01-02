//! The `revu` program in a terminal of its own, which `script` makes.
#![cfg(unix)]

use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Enough for a busy machine.
const PATIENCE: Duration = Duration::from_secs(30);

/// A terminal, closed when dropped.
struct Terminal(Child);

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_closed_terminal_ends_revu_the_usual_way() {
    // So that what it does as it quits is done: it stops the agent and
    // removes the conversations. Offline, and with a made-up token.
    let home = tempfile::tempdir().unwrap();
    let status = home.path().join("status");
    // The shell outlives the terminal, to tell how revu ended.
    let run = format!(
        "trap '' HUP; stty rows 24 cols 80; '{}'; echo $? > '{}'",
        env!("CARGO_BIN_EXE_revu"),
        status.display()
    );
    let mut script = Command::new("script");
    if cfg!(target_os = "linux") {
        script.args(["-qec", &run, "/dev/null"]);
    } else {
        script.args(["-q", "/dev/null", "sh", "-c", &run]);
    }
    let mut terminal = script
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
        .map(Terminal)
        .expect("`script`, which makes a terminal");

    let mut shown = terminal.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut some = [0; 4096];
        while let Ok(n @ 1..) = shown.read(&mut some) {
            let _ = tx.send(String::from_utf8_lossy(&some[..n]).into_owned());
        }
    });
    let mut screen = String::new();
    let deadline = Instant::now() + PATIENCE;
    while !screen.contains("requested") {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(more) => screen.push_str(&more),
            Err(_) => panic!("revu didn't show its list: {screen:?}"),
        }
    }
    // By then it watches for the terminal closing.
    sleep(Duration::from_millis(500));
    drop(terminal);

    let deadline = Instant::now() + PATIENCE;
    let ended: i32 = loop {
        let said = fs::read_to_string(&status).unwrap_or_default();
        if let Ok(ended) = said.trim().parse() {
            break ended;
        }
        assert!(Instant::now() < deadline, "revu still runs");
        sleep(Duration::from_millis(50));
    };
    // A shell says 128 and more for a program that a signal ended.
    assert!(ended < 128, "a signal ended revu: {ended}");
}
