//! What goes wrong in daily use, each case made to happen on purpose.

mod place;

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Child, Command, Stdio};
use std::ptr::null;

use place::{Place, agent, fails, succeeds, text, until};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

impl Place {
    fn background(&self, arguments: &[&str]) -> Child {
        self.command(arguments).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("legatus runs")
    }

    fn kill_the_holder(&self, task: &str) {
        let holder = self.record(task)["holder"].as_u64().unwrap() as u32;
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, holder);
            assert!(!process.is_null());
            let process = OwnedHandle::from_raw_handle(process);
            assert_ne!(TerminateProcess(process.as_raw_handle(), 1), 0);
        }
    }
}

/// A shell in a Windows job, as programs that start agents have it.
struct Shell {
    shell: Child,
    job: OwnedHandle,
}

impl Shell {
    fn new(place: &Place, lets_go: bool) -> Shell {
        let mut shell = Command::new(agent());
        shell.args(["launch", env!("CARGO_BIN_EXE_legatus")]).current_dir(&place.folder).env("LEGATUS_HOME", place.folder.join("home"));
        shell.env("TEST_OUTSIDE", std::process::id().to_string()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let shell = shell.spawn().expect("the launcher runs");
        let job = unsafe {
            let job = CreateJobObjectW(null(), null());
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = if lets_go { JOB_OBJECT_LIMIT_BREAKAWAY_OK } else { 0 };
            let size = size_of_val(&limits) as u32;
            assert_ne!(SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size), 0);
            assert_ne!(AssignProcessToJobObject(job, shell.as_raw_handle()), 0);
            OwnedHandle::from_raw_handle(job)
        };
        Shell { shell, job }
    }

    /// Starts an agent from the shell and then ends all that is in its job. Gives what the shell said.
    fn start_and_end(mut self, task: &str, words: &str, place: &Place) -> String {
        let line = serde_json::to_string(&["start", task, words, "--", &agent()]).unwrap();
        writeln!(self.shell.stdin.as_mut().expect("piped"), "{line}").unwrap();
        let mut output = BufReader::new(self.shell.stdout.take().expect("piped"));
        let mut said = String::new();
        while !said.contains("it works") {
            assert_ne!(output.read_line(&mut said).expect("text"), 0, "{said}");
        }
        place.until_the_script_runs(task);
        assert_ne!(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) }, 0);
        self.shell.wait().expect("it ends");
        self.shell.stderr.take().expect("piped").read_to_string(&mut said).expect("text");
        said
    }
}

#[test]
fn a_holder_that_is_killed_leaves_nothing_running_and_no_open_turn() {
    for words in ["work", "leave"] {
        let place = Place::new("killed");
        place.start("one", words);
        place.until_the_script_runs("one");
        place.kill_the_holder("one");
        // Nobody calls legatus here, neither for the script nor for the turn.
        until("the script and its child are gone", || place.alive("one") == 0);
        until("the turn is over", || place.turn("one") == "over, closed" && place.record("one")["open"] == false);
        assert!(fails(&place.run(&["wait", "one"])).contains("how its turn ended is not known"));
        succeeds(&place.run(&["say", "one", "recall"]));
        assert_eq!(succeeds(&place.run(&["wait", "one"])), format!("{words}, recall"), "the end of the turn said nothing to the agent");
    }
}

#[test]
fn a_stop_ends_what_has_left_the_job() {
    let place = Place::new("left");
    for how in [&["stop", "one"][..], &["stop", "one", "--now"]] {
        place.start("one", "leave");
        place.until_the_script_runs("one");
        succeeds(&place.run(how));
        assert_eq!(place.alive("one"), 0);
    }
}

#[test]
fn an_agent_outlives_the_shell_that_started_it() {
    let place = Place::new("outlives");
    let said = Shell::new(&place, true).start_and_end("one", "work", &place);
    assert!(!said.contains("it ends with whoever"), "{said}");
    assert_eq!(place.alive("one"), 2);
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard enough");
}

/// Everything goes at once here, the guard too, as when the machine is switched off.
#[test]
fn a_turn_that_nobody_could_end_is_ended_by_the_next_command() {
    let place = Place::new("off");
    for task in ["one", "two", "three"] {
        let said = Shell::new(&place, false).start_and_end(task, "leave", &place);
        assert!(said.contains("it ends with whoever started it"), "{said}");
        assert_eq!((place.turn(task).as_str(), place.alive(task)), ("open", 2), "whoever is outside every job runs on");
    }
    assert!(fails(&place.run(&["wait", "one"])).contains("how its turn ended is not known"));
    assert_eq!((place.turn("one").as_str(), place.alive("one")), ("over, closed", 0));
    succeeds(&place.run(&["say", "two", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "two"])), "leave, recall");
    assert_eq!(place.alive("two"), 0);
    // The start of any other agent is enough for one that nobody asks for again.
    place.start("four", "hello");
    until("the turn is over", || place.turn("three") == "over, closed" && place.alive("three") == 0);
}

/// What it had started runs on after a crash, and holds its output open.
#[test]
fn an_agent_that_goes_away_is_named_and_can_be_taken_up_again() {
    for words in ["die", "crash"] {
        let place = Place::new(words);
        place.start("one", words);
        until("its end is written down", || place.record("one")["ended"] != "");
        let why = fails(&place.run(&["wait", "one"]));
        assert!(why.contains("the agent ended before its turn did (exit code: 7)") && why.contains(&place.session("one")), "{why}");
        assert_eq!((place.turn("one").as_str(), place.alive("one")), ("over, closed", 0));
        assert_eq!(fails(&place.run(&["wait", "one"])), why, "a second wait");
        succeeds(&place.run(&["say", "one", "recall"]));
        assert_eq!(succeeds(&place.run(&["wait", "one"])), format!("{words}, recall"));
    }
}

#[test]
fn an_agent_that_does_not_answer_a_stop_can_be_ended() {
    let place = Place::new("hangs");
    place.start("one", "hang");
    place.until_the_script_runs("one");
    let mut stops = place.background(&["stop", "one"]);
    succeeds(&place.run(&["stop", "one", "--now"]));
    assert_eq!(place.alive("one"), 0);
    succeeds(&stops.wait_with_output_of());
    until("the turn is over", || place.turn("one") == "over, closed");
    assert!(fails(&place.run(&["wait", "one"])).contains("its turn ended: it was stopped with --now"));
}

trait Finished {
    fn wait_with_output_of(&mut self) -> std::process::Output;
}

impl Finished for Child {
    fn wait_with_output_of(&mut self) -> std::process::Output {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        self.stdout.take().expect("piped").read_to_end(&mut stdout).expect("read");
        self.stderr.take().expect("piped").read_to_end(&mut stderr).expect("read");
        std::process::Output { status: self.wait().expect("it ends"), stdout, stderr }
    }
}

#[test]
fn an_agent_that_cannot_begin_says_why() {
    let place = Place::new("begin");
    let start = |kind: &str| fails(&place.run(&["start", "one", "hello", "--", &agent(), kind]));
    let why = start("locked");
    assert!(why.contains("not signed in"), "{why}");
    let why = start("other");
    assert!(why.contains("the agent ended before its turn did (exit code: 0)") && why.contains("one.log"), "{why}");
    assert!(fs::read_to_string(place.file("one", "log")).expect("a log").contains("this is no ACP"));
    assert!(fails(&place.run(&["wait", "one"])).contains("no agent has worked on it"));
}

#[test]
fn an_agent_that_never_answers_can_be_stopped() {
    let place = Place::new("silent");
    let mut start = place.background(&["start", "one", "hello", "--", &agent(), "silent"]);
    until("it was greeted", || fs::read_to_string(place.file("one", "log")).is_ok_and(|log| log.contains("initialize")));
    assert_eq!(succeeds(&place.run(&["read", "one"])), "one: at work, waiting for the turn to start");
    let mut wait = place.background(&["wait", "one"]);
    assert!(succeeds(&place.run(&["stop", "one"])).contains("ended before it had the words"));
    let why = fails(&start.wait_with_output_of());
    assert!(why.contains("stopped before it had the words"), "{why}");
    fails(&wait.wait_with_output_of());
}

#[test]
fn lines_that_are_no_acp_or_very_long_do_no_harm() {
    let place = Place::new("lines");
    succeeds(&place.run(&["start", "one", "hello", "--", &agent(), "noisy"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard hello");
    succeeds(&place.run(&["say", "one", "huge"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])).len(), 20_000_000);
}

#[test]
fn a_log_that_cannot_be_written_does_not_end_the_turn() {
    let place = Place::new("log");
    place.start("one", "work");
    place.until_the_script_runs("one");
    // As with a full disk, each write fails from here on.
    let log = File::open(place.file("one", "log")).expect("a log");
    log.lock().expect("a lock");
    until("words without a log", || succeeds(&place.run(&["read", "one"])).starts_with("working\none: at work, "));
    succeeds(&place.run(&["say", "one", "enough"]));
    let waited = place.run(&["wait", "one"]);
    assert_eq!(succeeds(&waited), "heard enough");
    assert!(text(&waited.stderr).contains("its log has gaps"), "{}", text(&waited.stderr));
}

#[test]
fn a_record_that_somebody_reads_or_that_cannot_be_written_is_told_from_a_good_one() {
    let place = Place::new("record");
    place.start("one", "work");
    // Most programs that read a file keep others from replacing it.
    let reader = OpenOptions::new().read(true).share_mode(3).open(place.file("one", "json")).expect("a record");
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard enough");
    drop(reader);

    succeeds(&place.run(&["say", "one", "work"]));
    let new = OpenOptions::new().create(true).write(true).truncate(true).share_mode(0).open(place.file("one", "json.new")).expect("it");
    succeeds(&place.run(&["say", "one", "enough"]));
    let why = fails(&place.run(&["wait", "one"]));
    assert!(why.contains("could not write that down"), "{why}");
    assert!(fs::read_to_string(place.file("one", "err")).expect("errors").contains("could not be written down"));
    drop(new);
    succeeds(&place.run(&["say", "one", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "work, enough, work, enough, recall");
}

#[test]
fn of_starts_at_once_one_wins_and_the_name_can_be_used_again() {
    let place = Place::new("starts");
    let mut starts: Vec<_> = (0..6).map(|_| place.background(&["start", "one", "work", "--", &agent()])).collect();
    let done: Vec<_> = starts.iter_mut().map(Finished::wait_with_output_of).collect();
    let (won, lost): (Vec<_>, Vec<_>) = done.iter().partition(|output| output.status.success());
    assert_eq!(won.len(), 1);
    for output in lost {
        assert!(fails(output).contains("runs already"), "{}", text(&output.stderr));
    }
    assert!(succeeds(won[0]).contains(&place.session("one")));
    succeeds(&place.run(&["stop", "one"]));
    let (session, begun) = (place.session("one"), |log: &str| log.matches("\"initialize\"").count());
    let log = || fs::read_to_string(place.file("one", "log")).expect("a log");
    assert_eq!(begun(&log()), 1, "the others wrote into its log or cut it off");
    place.start("one", "recall");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "recall");
    assert_ne!(place.session("one"), session);
    assert_eq!(begun(&log()), 1, "the log is that of the new conversation");
}

#[test]
fn words_said_while_an_agent_ends_take_it_up_again() {
    let place = Place::new("ends");
    fs::write(place.folder.join("linger"), "").expect("a file");
    place.start("one", "linger");
    // Its turn is over now, but the holder waits for its end.
    until("the turn is over", || place.record("one")["ended"] == "end_turn");
    let mut says: Vec<_> = ["a", "b", "c", "d"].map(|word| place.background(&["say", "one", word])).into();
    fs::remove_file(place.folder.join("linger")).expect("it goes");
    for say in &mut says {
        succeeds(&say.wait_with_output_of());
    }
    succeeds(&place.run(&["say", "one", "enough"]));
    place.run(&["wait", "one"]);
    let mut said: Vec<_> =
        fs::read_to_string(place.folder.join(place.session("one") + ".said")).expect("words").lines().map(str::to_owned).collect();
    said.sort();
    assert_eq!(said, ["a", "b", "c", "d", "enough", "linger"]);
}

/// The agent has answered everything, but not written it down yet.
#[test]
fn a_holder_that_is_killed_while_the_agent_ends_leaves_no_half_written_turn() {
    let place = Place::new("half");
    fs::write(place.folder.join("linger"), "").expect("a file");
    place.start("one", "work");
    succeeds(&place.run(&["say", "one", "enough"]));
    until("the turn is over", || place.record("one")["ended"] == "end_turn");
    assert_eq!(place.turn("one"), "over");
    place.kill_the_holder("one");
    fs::remove_file(place.folder.join("linger")).expect("it goes");
    until("the turn is written down", || place.turn("one") == "over, closed");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard enough");
}

#[test]
fn read_does_not_send_an_unknown_request_to_an_older_holder() {
    let place = Place::new("old-read");
    place.start("one", "work");
    place.until_the_script_runs("one");
    let mut record = place.record("one");
    record.as_object_mut().unwrap().remove("recent").unwrap();
    fs::write(place.file("one", "json"), record.to_string()).unwrap();
    // This holder would answer with "working" if the command sent Read despite the old record.
    assert_eq!(succeeds(&place.run(&["read", "one"])), "one: at work, this holder predates read");
    assert_eq!(place.alive("one"), 2);
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard enough");
}

/// The form in which a command speaks to a holder, and the record, are those of every version, since a newer one is installed while agents work.
#[test]
fn an_older_version_is_understood_and_understands() {
    let place = Place::new("older");
    place.start("one", "work");
    let folder = place.folder.join("home").canonicalize().expect("a folder");
    let folder = folder.to_str().expect("a path").trim_start_matches(r"\\?\").replace(':', "").replace('\\', "!");
    let mut pipe = OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\legatus!{folder}!one")).expect("the holder's pipe");
    pipe.write_all(b"{\"Say\":\"more\"}\n").expect("it reads");
    let mut answer = [0];
    pipe.read_exact(&mut answer).expect("an answer");
    assert_eq!(answer, *b"\n");
    pipe.write_all(b"\"Stop\"\n").expect("it reads");
    assert_eq!(pipe.read(&mut answer).unwrap_or(0), 0, "it ends");
    assert!(fails(&place.run(&["wait", "one"])).contains("cancelled"));

    let mut record = place.record("one");
    record.as_object_mut().expect("an object").remove("environment").expect("an environment");
    fs::write(place.file("one", "json"), record.to_string()).expect("a record");
    succeeds(&place.run(&["say", "one", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "work, more, recall");
}
