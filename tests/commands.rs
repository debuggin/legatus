//! The four commands, each a process of its own as in real use, with the agent in examples/test_agent.rs.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// A folder in which one agent works, and the folder where legatus keeps what it knows.
struct Place {
    folder: PathBuf,
}

impl Place {
    fn new(name: &str) -> Place {
        let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        fs::create_dir_all(folder.join("home")).expect("a folder for the test");
        Place { folder }
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().expect("legatus runs")
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_legatus"));
        command.args(arguments).current_dir(&self.folder).env("LEGATUS_HOME", self.folder.join("home")).stdin(Stdio::null());
        command
    }

    fn start(&self, task: &str, words: &str) {
        succeeds(&self.run(&["start", task, words, "--", &agent()]));
    }

    fn record(&self, task: &str) -> serde_json::Value {
        let text = fs::read(self.folder.join("home").join(format!("{task}.json"))).expect("a record");
        serde_json::from_slice(&text).expect("JSON")
    }

    fn session(&self, task: &str) -> String {
        self.record(task)["session"].as_str().expect("a session").to_owned()
    }

    /// What the agent wrote down about its turn.
    fn turn(&self, task: &str) -> String {
        fs::read_to_string(self.folder.join(self.session(task) + ".turn")).expect("a turn")
    }

    /// How many of the script and its child live: each keeps its file to itself.
    fn alive(&self, task: &str) -> usize {
        let held = |ending| {
            let file = self.folder.join(self.session(task) + ending);
            file.exists() && fs::File::open(file).is_err()
        };
        usize::from(held(".script")) + usize::from(held(".child"))
    }

    fn until_the_script_runs(&self, task: &str) {
        let began = Instant::now();
        while self.alive(task) < 2 {
            assert!(began.elapsed() < Duration::from_secs(60), "the script did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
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

fn agent() -> String {
    // Cargo builds the examples beside the program before it runs the tests.
    let agent = PathBuf::from(env!("CARGO_BIN_EXE_legatus")).with_file_name("examples").join("test_agent.exe");
    agent.to_str().expect("a path in UTF-8").to_owned()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

fn succeeds(output: &Output) -> String {
    assert!(output.status.success(), "{}{}", text(&output.stdout), text(&output.stderr));
    text(&output.stdout)
}

fn fails(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{}{}", text(&output.stdout), text(&output.stderr));
    text(&output.stderr)
}

#[test]
fn a_turn_ends_with_the_last_words() {
    let place = Place::new("turn");
    place.start("one", "good \"morning\" \\ ü\nsecond line");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard good \"morning\" \\ ü\nsecond line");
    assert_eq!(place.turn("one"), "over, closed");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard good \"morning\" \\ ü\nsecond line", "a second wait");
}

#[test]
fn words_reach_the_agent_while_it_works() {
    let place = Place::new("say");
    place.start("one", "work");
    place.until_the_script_runs("one");
    let waits = place.command(&["wait", "one"]).stdout(Stdio::piped()).spawn().expect("legatus runs");
    succeeds(&place.run(&["say", "one", "go", "on"]));
    assert_eq!(place.alive("one"), 2);
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&waits.wait_with_output().expect("it ends")), "heard enough");
    assert_eq!(place.alive("one"), 0, "what the agent left behind ends with it");
}

#[test]
fn a_stop_ends_turn_script_and_child_and_the_conversation_goes_on() {
    let place = Place::new("stop");
    place.start("one", "work");
    place.until_the_script_runs("one");
    let waits = place.command(&["wait", "one"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("legatus runs");
    succeeds(&place.run(&["stop", "one"]));
    assert_eq!(place.alive("one"), 0);
    assert_eq!(place.turn("one"), "over, closed");
    assert!(fails(&waits.wait_with_output().expect("it ends")).contains("cancelled"));
    let session = place.session("one");
    succeeds(&place.run(&["say", "one", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "work, recall");
    assert_eq!(place.session("one"), session);
}

#[test]
fn a_holder_that_is_killed_leaves_nothing_running_and_a_stop_ends_the_turn() {
    let place = Place::new("killed");
    place.start("one", "work");
    place.until_the_script_runs("one");
    let holder = place.record("one")["holder"].to_string();
    let waits = place.command(&["wait", "one"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("legatus runs");
    succeeds(&Command::new("taskkill").args(["/F", "/PID", &holder]).output().expect("taskkill runs"));
    assert!(fails(&waits.wait_with_output().expect("it ends")).contains("still open"));
    let began = Instant::now();
    while place.alive("one") > 0 {
        assert!(began.elapsed() < Duration::from_secs(60), "the script lives on");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(place.turn("one"), "open");
    succeeds(&place.run(&["stop", "one"]));
    assert_eq!(place.turn("one"), "over, closed");
    succeeds(&place.run(&["say", "one", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "work, recall", "the stop said nothing to the agent");
}

#[test]
fn an_agent_that_goes_away_is_named_and_can_be_taken_up_again() {
    let place = Place::new("dies");
    place.start("one", "die");
    let why = fails(&place.run(&["wait", "one"]));
    assert!(why.contains(&place.session("one")), "{why}");
    assert_eq!(place.record("one")["open"], true);
    succeeds(&place.run(&["say", "one", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "die, recall");
}

#[test]
fn an_agent_that_does_not_answer_a_stop_can_be_ended() {
    let place = Place::new("hangs");
    place.start("one", "hang");
    place.until_the_script_runs("one");
    let mut stops = place.command(&["stop", "one"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("legatus runs");
    assert!(fails(&place.run(&["stop", "one", "--now"])).contains("still open"));
    stops.wait().expect("it ends");
    assert_eq!(place.alive("one"), 0);
}

#[test]
fn agents_side_by_side_do_not_meet() {
    let (here, there) = (Place::new("here"), Place::new("there"));
    for (place, task) in [(&here, "one"), (&here, "two"), (&there, "one")] {
        place.start(task, "work");
        place.until_the_script_runs(task);
    }
    succeeds(&here.run(&["stop", "one"]));
    assert_eq!((here.alive("one"), here.alive("two"), there.alive("one")), (0, 2, 2));
    succeeds(&there.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&there.run(&["wait", "one"])), "heard enough");
    assert_eq!(here.alive("two"), 2);
    succeeds(&here.run(&["stop", "two"]));
}

#[test]
fn options_are_set_and_stay_set() {
    let place = Place::new("options");
    succeeds(&place.run(&["start", "one", "--set", "model=large", "--set", "fast=true", "options", "--", &agent()]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "large true");
    succeeds(&place.run(&["say", "one", "options"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "large true", "in a new process of the agent");

    let start = |options: [&str; 4]| fails(&place.run(&[&["start", "two"], &options[..], &["options", "--", &agent()]].concat()));
    assert!(start(["--set", "model=huge", "--set", "fast=true"]).contains("did not take the option model"));
    assert!(start(["--set", "fast=true", "--set", "model=large"]).contains("fast was set to true and is false"));
}

#[test]
fn a_question_for_permission_is_answered_with_no() {
    let place = Place::new("ask");
    place.start("one", "ask");
    let waited = place.run(&["wait", "one"]);
    assert_eq!(succeeds(&waited), "it said no");
    assert!(text(&waited.stderr).contains("format the disk"));
}

#[test]
fn what_cannot_be_done_is_said() {
    let place = Place::new("cannot");
    assert!(fails(&place.run(&["say", "one", "hello"])).contains("no agent was started"));
    assert!(fails(&place.run(&["start", "../one", "hello", "--", &agent()])).contains("no name for a task"));
    let why = fails(&place.run(&["start", "one", "hello", "--", "no-such-agent"]));
    assert!(why.contains("no-such-agent"), "{why}");
    assert!(fails(&place.run(&["start", "one", "--session", "gone", "hello", "--", &agent()])).contains("gone"));
    assert_eq!(place.run(&["start", "one", "hello"]).status.code(), Some(2));

    place.start("one", "fail");
    assert!(fails(&place.run(&["wait", "one"])).contains("as it was told"));

    place.start("one", "work");
    assert!(fails(&place.run(&["start", "one", "hello", "--", &agent()])).contains("runs already"));
    succeeds(&place.run(&["stop", "one"]));

    succeeds(&place.run(&["start", "two", "hello", "--", &agent(), "bare"]));
    succeeds(&place.run(&["wait", "two"]));
    assert!(fails(&place.run(&["say", "two", "hello"])).contains("take up a conversation again"));
}
