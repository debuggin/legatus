//! Where a test lets agents work, and how it calls legatus there.
#![allow(dead_code)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// A folder in which one agent works, and the folder where legatus keeps what it knows.
pub struct Place {
    pub folder: PathBuf,
}

impl Place {
    pub fn new(name: &str) -> Place {
        let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        fs::create_dir_all(folder.join("home")).expect("a folder for the test");
        Place { folder }
    }

    pub fn run(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().expect("legatus runs")
    }

    pub fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_legatus"));
        command.args(arguments).current_dir(&self.folder).env("LEGATUS_HOME", self.folder.join("home")).stdin(Stdio::null());
        command.env("HOME", &self.folder).env("USERPROFILE", &self.folder);
        command.env("TEST_LEGATUS", env!("CARGO_BIN_EXE_legatus"));
        command.env("TEST_OUTSIDE", std::process::id().to_string());
        command
    }

    pub fn start(&self, task: &str, words: &str) {
        succeeds(&self.run(&["start", task, words, "--", &agent()]));
    }

    /// A file that legatus keeps of the task.
    pub fn file(&self, task: &str, ending: &str) -> PathBuf {
        self.folder.join("home").join(format!("{task}.{ending}"))
    }

    pub fn record(&self, task: &str) -> serde_json::Value {
        let text = fs::read(self.file(task, "json")).expect("a record");
        serde_json::from_slice(&text).expect("JSON")
    }

    pub fn session(&self, task: &str) -> String {
        self.record(task)["session"].as_str().expect("a session").to_owned()
    }

    /// What the agent wrote down about its turn.
    pub fn turn(&self, task: &str) -> String {
        fs::read_to_string(self.folder.join(self.session(task) + ".turn")).expect("a turn")
    }

    /// How many of the script and its child live: each keeps its file to itself.
    pub fn alive(&self, task: &str) -> usize {
        let held = |ending| {
            let file = self.folder.join(self.session(task) + ending);
            fs::File::open(file).is_ok_and(|file| matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)))
        };
        usize::from(held(".script")) + usize::from(held(".child"))
    }

    pub fn until_the_script_runs(&self, task: &str) {
        until("the script runs", || self.alive(task) == 2);
    }
}

impl Drop for Place {
    /// Whatever a test that failed left running ends here.
    fn drop(&mut self) {
        for file in fs::read_dir(self.folder.join("home")).into_iter().flatten().flatten() {
            if let Some(task) = file.file_name().to_str().and_then(|name| name.strip_suffix(".json")) {
                let _ = self.run(&["stop", task, "--now"]);
            }
        }
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Looks until it is so. The time is only there for a test that fails.
pub fn until(what: &str, mut is: impl FnMut() -> bool) {
    let began = Instant::now();
    while !is() {
        assert!(began.elapsed() < Duration::from_secs(60), "never came: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn agent() -> String {
    // Cargo builds the examples beside the program before it runs the tests.
    let agent = PathBuf::from(env!("CARGO_BIN_EXE_legatus")).with_file_name("examples").join(exe("test_agent"));
    agent.to_str().expect("a path in UTF-8").to_owned()
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

pub fn succeeds(output: &Output) -> String {
    assert!(output.status.success(), "{}{}", text(&output.stdout), text(&output.stderr));
    text(&output.stdout)
}

pub fn fails(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{}{}", text(&output.stdout), text(&output.stderr));
    text(&output.stderr)
}
pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}
