//! Runs the real `otop --record`, each time with its own private runtime folder.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use rustix::process::Signal;

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("otop-record-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn file(&self) -> PathBuf {
        self.0.join("otop/history")
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stops its recorder when a test fails.
struct Recorder(Child);

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn otop(runtime: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_otop"));
    c.arg("--record").env("XDG_RUNTIME_DIR", runtime).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    c
}

/// Starts a recorder and waits for it to write a sample that is not in the file yet.
fn start(temp: &Temp) -> Recorder {
    let before = std::fs::read(temp.file()).unwrap_or_default();
    let child = Recorder(otop(&temp.0).spawn().expect("spawn"));
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
        let now = std::fs::read(temp.file()).unwrap_or_default();
        if now.len() > 48 && now[48..].iter().any(|b| *b != 0) && now != before {
            return child;
        }
    }
    panic!("no sample in 20 s");
}

fn fails(mut c: Command) -> String {
    let Output { status, stderr, .. } = c.output().expect("run");
    assert_eq!(status.code(), Some(1));
    String::from_utf8_lossy(&stderr).into_owned()
}

/// Slots that are not empty.
fn used(temp: &Temp) -> usize {
    let bytes = std::fs::read(temp.file()).expect("read");
    let size = u32::from_le_bytes(bytes[28..32].try_into().expect("size")) as usize;
    bytes[48..].chunks(size).filter(|s| s.iter().any(|b| *b != 0)).count()
}

#[test]
fn a_second_recorder_exits_with_a_message() {
    let temp = Temp::new("second");
    let _first = start(&temp);
    assert!(fails(otop(&temp.0)).contains("already running"));
}

#[test]
fn any_signal_leaves_a_file_that_the_next_recorder_continues() {
    let temp = Temp::new("signals");
    for (i, signal) in [Signal::TERM, Signal::INT, Signal::KILL].into_iter().enumerate() {
        let mut r = start(&temp);
        rustix::process::kill_process(rustix::process::Pid::from_child(&r.0), signal).expect("kill");
        let begin = Instant::now();
        let status = r.0.wait().expect("wait");
        assert!(begin.elapsed() < Duration::from_millis(500), "it stops at once");
        assert_eq!(status.signal(), Some(signal.as_raw()));
        assert!(used(&temp) > i, "the samples of the runs before are still there");
    }
}

#[test]
fn no_runtime_folder_is_a_clear_error() {
    for value in [None, Some(""), Some("relative")] {
        let mut c = otop(Path::new("/"));
        match value {
            None => c.env_remove("XDG_RUNTIME_DIR"),
            Some(v) => c.env("XDG_RUNTIME_DIR", v),
        };
        assert!(fails(c).contains("XDG_RUNTIME_DIR"));
    }
}
