use super::*;
use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

impl Place {
    fn holder(&self, task: &str) -> i32 {
        let id = self.record(task)["holder"].as_i64().unwrap() as i32;
        assert!(id > 1);
        assert_eq!(unsafe { libc::getsid(id) }, id);
        id
    }

    pub fn kill_the_holder(&self, task: &str) {
        assert_eq!(unsafe { libc::kill(self.holder(task), libc::SIGKILL) }, 0);
    }
}

/// End the launcher's entire process group after the agent has begun work.
pub fn end_shell(place: &Place) {
    let mut shell = Command::new(agent())
        .args(["launch", env!("CARGO_BIN_EXE_legatus")])
        .current_dir(&place.folder)
        .env("LEGATUS_HOME", place.folder.join("home"))
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let line = serde_json::to_string(&["start", "one", "work", "--", &agent()]).unwrap();
    writeln!(shell.stdin.as_mut().unwrap(), "{line}").unwrap();
    let mut reply = String::new();
    BufReader::new(shell.stdout.take().unwrap()).read_line(&mut reply).unwrap();
    assert!(reply.contains("it works"), "{reply}");
    place.until_the_script_runs("one");
    assert_ne!(shell.id() as i32, place.holder("one"));
    assert_eq!(unsafe { libc::killpg(shell.id() as i32, libc::SIGKILL) }, 0);
    shell.wait().unwrap();
}

/// End the holder and its guard together. The detached script survives them
/// until a new holder finds its inherited mark.
pub fn interrupt(place: &Place) {
    let tasks = ["one", "two", "three"];
    for task in tasks {
        place.start(task, "leave");
        place.until_the_script_runs(task);
    }
    for task in tasks {
        let holder = place.holder(task);
        assert_eq!(unsafe { libc::killpg(holder, libc::SIGKILL) }, 0);
        until("the socket has closed", || connect(place, task).is_err());
        assert_eq!((place.turn(task).as_str(), place.alive(task)), ("open", 2));
    }
}

pub fn exit(code: i32) -> String {
    format!("exit status: {code}")
}

/// Closing a FIFO's last reader makes every later write fail with EPIPE.
pub fn block_log(place: &Place) {
    let path = place.file("one", "log");
    let name = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let reader = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).unwrap();
    place.start("one", "work");
    place.until_the_script_runs("one");
    until("words without a log", || succeeds(&place.run(&["read", "one"])).starts_with("working\none: at work, "));
    drop(reader);
    succeeds(&place.run(&["say", "one", "enough"]));
}

pub fn reader(place: &Place) -> File {
    File::open(place.file("one", "json")).unwrap()
}

pub struct Block(PathBuf);

impl Drop for Block {
    fn drop(&mut self) {
        fs::remove_dir(&self.0).unwrap();
    }
}

pub fn block_record(place: &Place) -> Block {
    let path = place.file("one", "json.new");
    fs::create_dir(&path).unwrap();
    Block(path)
}

fn connect(place: &Place, task: &str) -> std::io::Result<UnixStream> {
    let folder = place.folder.join("home").canonicalize()?;
    let digest = Sha256::new().chain_update(folder.as_os_str().as_encoded_bytes()).chain_update([0]).chain_update(task).finalize();
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    UnixStream::connect(format!("/tmp/legatus-{}/{name}", unsafe { libc::geteuid() }))
}

pub fn join(place: &Place) -> UnixStream {
    connect(place, "one").unwrap()
}
