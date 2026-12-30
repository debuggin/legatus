use super::*;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Command;
use std::ptr::null;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

impl Place {
    pub fn kill_the_holder(&self, task: &str) {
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

pub fn end_shell(place: &Place) {
    let said = Shell::new(place, true).start_and_end("one", "work", place);
    assert!(!said.contains("it ends with whoever"), "{said}");
}

pub fn interrupt(place: &Place) {
    for task in ["one", "two", "three"] {
        let said = Shell::new(place, false).start_and_end(task, "leave", place);
        assert!(said.contains("it ends with whoever started it"), "{said}");
        assert_eq!((place.turn(task).as_str(), place.alive(task)), ("open", 2), "whoever is outside every job runs on");
    }
}

pub fn exit(code: i32) -> String {
    format!("exit code: {code}")
}

pub fn block_log(place: &Place) {
    place.start("one", "work");
    place.until_the_script_runs("one");
    // As with a full disk, each write fails from here on.
    let log = File::open(place.file("one", "log")).expect("a log");
    log.lock().expect("a lock");
    until("words without a log", || succeeds(&place.run(&["read", "one"])).starts_with("working\none: at work, "));
    succeeds(&place.run(&["say", "one", "enough"]));
}

pub fn reader(place: &Place) -> File {
    // Most programs that read a file keep others from replacing it.
    OpenOptions::new().read(true).share_mode(3).open(place.file("one", "json")).expect("a record")
}

pub fn block_record(place: &Place) -> File {
    OpenOptions::new().create(true).write(true).truncate(true).share_mode(0).open(place.file("one", "json.new")).expect("it")
}

pub fn join(place: &Place) -> File {
    let folder = place.folder.join("home").canonicalize().expect("a folder");
    let folder = folder.to_str().expect("a path").trim_start_matches(r"\\?\").replace(':', "").replace('\\', "!");
    OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\legatus!{folder}!one")).expect("the holder's pipe")
}
