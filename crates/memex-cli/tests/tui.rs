//! Drives the real `memex` binary inside a pseudo-terminal: the full-screen
//! assistant must draw its menus, follow the keys, and give the terminal
//! back as it found it. Nothing here needs root, systemd or the network.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const ENTER_ALTERNATE_SCREEN: &str = "\x1b[?1049h";
const LEAVE_ALTERNATE_SCREEN: &str = "\x1b[?1049l";
const DOWN: &str = "\x1b[B";
const ESC: &str = "\x1b";

/// A program running on its own terminal, 80 columns by 24 lines.
struct Session {
    child: Child,
    keyboard: File,
    output: Receiver<Vec<u8>>,
    seen: String,
}

fn terminal_pair() -> (OwnedFd, OwnedFd) {
    let (mut controller, mut terminal) = (0, 0);
    let size = libc::winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: `openpty` only writes the two descriptors it returns, which
    // are owned from here on.
    let status = unsafe {
        libc::openpty(&mut controller, &mut terminal, std::ptr::null_mut(), std::ptr::null_mut(), &size)
    };
    assert_eq!(status, 0, "openpty failed: {}", std::io::Error::last_os_error());
    // SAFETY: both descriptors were just created and belong to nobody else.
    unsafe { (OwnedFd::from_raw_fd(controller), OwnedFd::from_raw_fd(terminal)) }
}

/// True when the terminal behind `fd` echoes and reads line by line, as a
/// shell expects to find it.
fn cooked(fd: &OwnedFd) -> bool {
    // SAFETY: `termios` is plain data, fully written by `tcgetattr`.
    let mut state: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is an open terminal for the whole call.
    assert_eq!(unsafe { libc::tcgetattr(fd.as_raw_fd(), &mut state) }, 0);
    state.c_lflag & libc::ICANON != 0 && state.c_lflag & libc::ECHO != 0
}

impl Session {
    fn start(config: &Path, args: &[&str], term: &str) -> (Session, OwnedFd) {
        let (controller, terminal) = terminal_pair();
        let stdio = || Stdio::from(terminal.try_clone().unwrap());
        let child = Command::new(env!("CARGO_BIN_EXE_memex"))
            .args(args)
            .env_clear()
            .env("TERM", term)
            .env("MEMEX_CONFIG", config)
            .env("MEMEX_UPDATE_URL", "http://127.0.0.1:1/feed")
            .stdin(stdio())
            .stdout(stdio())
            .stderr(stdio())
            .spawn()
            .unwrap();
        let mut reader = File::from(controller.try_clone().unwrap());
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            // Ends with an error once the program has closed the terminal.
            while let Ok(n) = reader.read(&mut buffer) {
                if n == 0 || tx.send(buffer[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        (Session { child, keyboard: File::from(controller), output, seen: String::new() }, terminal)
    }

    /// Waits until the program has written `text`; returns everything
    /// written since the previous call. For line-by-line output only: a
    /// full-screen program draws cell by cell, see [`Session::expect_screen`].
    fn expect(&mut self, text: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut fresh = String::new();
        while !fresh.contains(text) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => fresh.push_str(&String::from_utf8_lossy(&bytes)),
                Err(_) => panic!("`{text}` never appeared. Since the last check:\n{fresh:?}"),
            }
        }
        self.seen.push_str(&fresh);
        fresh
    }

    /// Waits until the screen shows every one of `texts`; returns the screen.
    fn expect_screen(&mut self, texts: &[&str]) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let screen = render(&self.seen);
            if texts.iter().all(|text| screen.contains(text)) {
                return screen;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => self.seen.push_str(&String::from_utf8_lossy(&bytes)),
                Err(_) => panic!("{texts:?} never appeared together. The screen:\n{screen}"),
            }
        }
    }

    fn press(&mut self, keys: &str) {
        self.keyboard.write_all(keys.as_bytes()).unwrap();
    }

    /// Waits for the program to end; returns its exit code and what it
    /// wrote since the last check.
    fn finish(mut self) -> (i32, String) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "the program did not end");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut rest = String::new();
        while let Ok(bytes) = self.output.recv_timeout(Duration::from_millis(200)) {
            rest.push_str(&String::from_utf8_lossy(&bytes));
        }
        (status.code().unwrap_or(-1), rest)
    }
}

/// What a terminal of 80 columns by 24 lines shows after receiving
/// `output`: just enough of a terminal to follow a program that positions
/// its cursor and writes text. Colors and other attributes are ignored.
fn render(output: &str) -> String {
    let mut cells = vec![vec![' '; 80]; 24];
    let (mut row, mut column) = (0usize, 0usize);
    let mut chars = output.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' if chars.peek() == Some(&'[') => {
                chars.next();
                let mut arguments = String::new();
                let command = loop {
                    match chars.next() {
                        Some(c) if c.is_ascii_alphabetic() => break c,
                        Some(c) => arguments.push(c),
                        None => return String::new(),
                    }
                };
                let mut numbers = arguments.split(';').map(|n| n.parse::<usize>().unwrap_or(1));
                match command {
                    'H' => {
                        row = numbers.next().unwrap_or(1).clamp(1, 24) - 1;
                        column = numbers.next().unwrap_or(1).clamp(1, 80) - 1;
                    }
                    'J' => cells.iter_mut().flatten().for_each(|cell| *cell = ' '),
                    _ => {}
                }
            }
            '\r' => column = 0,
            '\n' => row = (row + 1).min(23),
            c if !c.is_control() && column < 80 => {
                cells[row][column] = c;
                column += 1;
            }
            _ => {}
        }
    }
    cells
        .iter()
        .map(|line| line.iter().collect::<String>().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A configuration file pointing at an initialized, empty data directory.
fn instance() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::write(
        dir.path().join("config.toml"),
        format!("data_dir = \"{}\"\npublic_url = \"https://brain.example.com\"\n", data.display()),
    )
    .unwrap();
    drop(memex_service::Service::open(&data).unwrap());
    dir
}

#[test]
fn the_assistant_runs_full_screen_and_gives_the_terminal_back() {
    let dir = instance();
    let (mut session, terminal) =
        Session::start(&dir.path().join("config.toml"), &["--lang", "en"], "xterm-256color");

    // The menu, on a cleared alternate screen, with the instance on top.
    let menu = session.expect_screen(&["What do you want to do?", "Quit"]);
    assert!(session.seen.contains(ENTER_ALTERNATE_SCREEN), "{:?}", session.seen);
    for expected in [
        concat!("Memex ", env!("CARGO_PKG_VERSION")),
        "Address: https://brain.example.com",
        "┃ ❯ Reinstall or change the access",
        "│   Notifications",
        "│   Uninstall",
    ] {
        assert!(menu.contains(expected), "missing `{expected}` in:\n{menu}");
    }
    assert!(!cooked(&terminal), "keys are read one by one while the interface runs");

    // Down, down, Enter: the third entry is the status, shown in its own
    // view; Esc comes back to the menu.
    session.press(DOWN);
    session.expect_screen(&["┃ ❯ Update Memex", "│   Reinstall"]);
    session.press("j");
    session.expect_screen(&["┃ ❯ Show the status"]);
    session.press("\r");
    let status = session.expect_screen(&["Database schema: version", "back to the menu"]);
    assert!(status.contains("Users: 0, brains: 0") && !status.contains("Uninstall"), "{status}");
    session.press(ESC);
    session.expect_screen(&["┃ ❯ Show the status", "Quit"]);

    // A submenu and back, then Esc leaves the assistant.
    session.press("\x1b[C");
    session.expect_screen(&["┃ ❯ Administrator access"]);
    session.press("\r");
    session.expect_screen(&["┃ ❯ Password-reset link", "│   Setup key", "│   Back"]);
    session.press(ESC);
    session.expect_screen(&["┃ ❯ Administrator access", "Quit"]);
    session.press(ESC);
    let (code, rest) = session.finish();
    assert_eq!(code, 0, "{rest:?}");
    assert!(rest.contains(LEAVE_ALTERNATE_SCREEN), "{rest:?}");
    assert!(cooked(&terminal), "the terminal is back to normal");
}

#[test]
fn ctrl_c_restores_the_terminal() {
    let dir = instance();
    let (mut session, terminal) =
        Session::start(&dir.path().join("config.toml"), &["--lang", "en"], "xterm-256color");
    session.expect_screen(&["Quit"]);
    session.press("\x03");
    let (code, rest) = session.finish();
    assert_eq!(code, 130, "{rest:?}");
    assert!(rest.contains(LEAVE_ALTERNATE_SCREEN), "{rest:?}");
    assert!(cooked(&terminal));
}

#[test]
fn plain_mode_on_request_or_on_a_dumb_terminal() {
    let dir = instance();
    let config = dir.path().join("config.toml");
    for (args, term) in
        [(&["--lang", "en", "--plain"][..], "xterm-256color"), (&["--lang", "en"][..], "dumb")]
    {
        let (mut session, terminal) = Session::start(&config, args, term);
        // The same menu, asked line by line on the normal screen.
        let first = session.expect("Quit");
        assert!(first.contains("setup assistant") && first.contains("Show the status"), "{first:?}");
        session.press(ESC);
        let (code, rest) = session.finish();
        assert_eq!(code, 0, "{rest:?}");
        let all = format!("{first}{rest}");
        assert!(!all.contains(ENTER_ALTERNATE_SCREEN), "{term}: {all:?}");
        assert!(cooked(&terminal));
    }
}
