//! A holder leads its own session. Its guard stays in the leader's group and
//! the agent runs in another. Only the holder owns the socket and its lock.

#[cfg_attr(target_os = "linux", path = "system_linux.rs")]
#[cfg_attr(target_os = "macos", path = "system_macos.rs")]
mod native;

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Stdio};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::UnixListener;
use tokio::process::Command;

pub const AGENTS: &str = "LEGATUS_AGENTS";
pub const NULL: &str = "/dev/null";

/// We launch the guard by absolute path. After an upgrade current_exe can
/// point to an unlinked image, but the original path still names Legatus.
pub fn launcher() -> io::Result<PathBuf> {
    let mut args = std::env::args_os();
    let program = args.next().map(PathBuf::from);
    if args.next().is_some_and(|arg| arg == "guard")
        && let Some(path) = program.filter(|path| path.is_absolute())
    {
        return Ok(path);
    }
    std::env::current_exe()
}

pub fn short_path(whole: PathBuf) -> PathBuf {
    whole
}

pub fn named(program: &str, name: &str) -> bool {
    Path::new(program).file_name().is_some_and(|file| file.eq_ignore_ascii_case(name))
}

pub fn agent(name: &str, _: &[(String, Option<String>)]) -> Command {
    let mut command = Command::new(name);
    command.process_group(0);
    command
}

pub fn scanner(program: OsString) -> crate::Result<Command> {
    Ok(Command::new(program))
}

pub fn set_inherited(handle: &dyn AsRawFd, inherited: bool) -> io::Result<()> {
    let flag = if inherited { 0 } else { libc::FD_CLOEXEC };
    if unsafe { libc::fcntl(handle.as_raw_fd(), libc::F_SETFD, flag) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub struct Started {
    pub process: Process,
}

impl Started {
    pub fn warn_if_bound(&self, _: &str) {}
}

pub fn start_apart(program: &Path, argument: &str, handles: [&dyn AsFd; 3]) -> io::Result<Started> {
    let [input, output, errors] = handles.map(|handle| handle.as_fd().try_clone_to_owned().map(Stdio::from));
    let mut command = process::Command::new(program);
    command.arg(argument).stdin(input?).stdout(output?).stderr(errors?);
    if argument == "hold" {
        // Only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    Ok(Started { process: Process::Child(Mutex::new(command.spawn()?)) })
}

pub struct Job(libc::pid_t);

impl Job {
    pub fn enter() -> crate::Result<Self> {
        Self::guarded().filter(|job| job.0 == process::id() as i32).ok_or_else(|| "the holder has no session of its own".into())
    }

    pub fn guarded() -> Option<Self> {
        let session = unsafe { libc::getsid(0) };
        (session > 0 && session == unsafe { libc::getpgrp() }).then_some(Self(session))
    }

    fn holds(&self, pid: libc::pid_t) -> bool {
        unsafe { libc::getsid(pid) == self.0 && libc::getpgid(pid) != self.0 }
    }
}

/// A child can start a new session, or run another Legatus. The mark goes with
/// it even then. A replacement holder knows only the mark of the earlier task.
pub fn end_family(job: Option<&Job>, mark: &str) -> io::Result<()> {
    loop {
        let mut found = false;
        for pid in native::processes()? {
            if pid <= 1 || pid == process::id() as i32 {
                continue;
            }
            let belongs = || job.is_some_and(|job| job.holds(pid)) || native::marked(pid, mark.as_bytes());
            if belongs() && native::end(pid, belongs)? {
                found = true;
            }
        }
        if !found {
            return Ok(());
        }
    }
}

fn marked<'a>(mut variables: impl Iterator<Item = &'a [u8]>, mark: &[u8]) -> bool {
    variables
        .find_map(|entry| entry.strip_prefix(b"LEGATUS_AGENTS="))
        .is_some_and(|marks| marks.windows(mark.len()).any(|part| part == mark))
}

#[test]
fn only_the_agents_variable_identifies_a_detached_process() {
    let mark = b"|task|123-456|";
    assert!(marked([b"LEGATUS_AGENTS=|outer|42-1||task|123-456|".as_slice()].into_iter(), mark));
    for other in [b"LEGATUS_AGENTS=|task|123-4567|".as_slice(), b"OTHER=LEGATUS_AGENTS=|task|123-456|", b"LEGATUS_AGENTS=|task2|123-456|"] {
        assert!(!marked([other].into_iter(), mark));
    }
}

// The canonical folder can be longer than sockaddr_un.sun_path. A digest keeps
// the socket name short, including on macOS, without discarding any separators.
pub fn name(folder: &Path, task: &str) -> String {
    let digest = Sha256::new().chain_update(folder.as_os_str().as_encoded_bytes()).chain_update([0]).chain_update(task).finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub type Pipe = std::os::unix::net::UnixStream;
pub type Guest = tokio::net::UnixStream;

pub enum Process {
    Child(Mutex<process::Child>),
    Joined(u32, File),
}

pub fn process_id(process: &Process) -> u32 {
    match process {
        Process::Child(child) => child.lock().unwrap().id(),
        Process::Joined(pid, _) => *pid,
    }
}

pub fn wait_until_gone(process: &Process) -> io::Result<()> {
    match process {
        Process::Child(child) => child.lock().unwrap().wait().map(drop),
        Process::Joined(_, file) => file.lock_shared(),
    }
}

/// Serialize publication with discovery. Never accept a directory that
/// another user could replace or enter, even on systems ignoring socket modes.
fn registry() -> io::Result<(PathBuf, File)> {
    let user = unsafe { libc::geteuid() };
    let folder = PathBuf::from(format!("/tmp/legatus-{user}"));
    match fs::DirBuilder::new().mode(0o700).create(&folder) {
        Err(why) if why.kind() == io::ErrorKind::AlreadyExists => {}
        made => made?,
    }
    let info = folder.symlink_metadata()?;
    if !info.is_dir() || info.uid() != user || info.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the Legatus socket directory is not private"));
    }
    let directory = File::open(&folder)?;
    directory.lock()?;
    Ok((folder, directory))
}

#[derive(Serialize, Deserialize)]
struct Owner {
    holder: u32,
    task: String,
    folder: PathBuf,
}

/// The file is locked for one holder's lifetime. Even after a crash or an
/// immediate restart, waiters have the file of the exact holder they joined.
fn owner(socket: &Path) -> io::Result<Option<(Owner, File)>> {
    let file = match File::open(socket.with_extension("owner")) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
        opened => opened?,
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => Ok(Some((serde_json::from_reader(&file)?, file))),
        Err(TryLockError::Error(why)) => Err(why),
    }
}

pub struct Listener {
    path: PathBuf,
    listener: UnixListener,
    _owner: File,
}

impl Listener {
    pub fn bind(name: &str, task: &str) -> io::Result<Self> {
        let (folder, _lock) = registry()?;
        let path = folder.join(name);
        if owner(&path)?.is_some() {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        // Stale entries have no lock. Unlink before creating a fresh inode.
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("owner"));
        let file = File::create_new(path.with_extension("owner"))?;
        file.lock()?;
        let folder = std::env::current_exe()?.parent().unwrap().canonicalize()?;
        serde_json::to_writer(&file, &Owner { holder: process::id(), task: task.into(), folder })?;
        let listener = UnixListener::bind(&path)?;
        Ok(Self { path, listener, _owner: file })
    }

    pub async fn accept(&mut self) -> io::Result<Option<Guest>> {
        self.listener.accept().await.map(|(stream, _)| Some(stream))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("owner"));
    }
}

pub fn join_pipe(name: &str) -> io::Result<Option<(Pipe, Process)>> {
    let (folder, _lock) = registry()?;
    let socket = folder.join(name);
    let Some((owner, file)) = owner(&socket)? else { return Ok(None) };
    match Pipe::connect(socket) {
        Ok(pipe) => Ok(Some((pipe, Process::Joined(owner.holder, file)))),
        Err(why) if matches!(why.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound) => Ok(None),
        Err(why) => Err(why),
    }
}

pub fn at_work(folder: &Path) -> io::Result<Vec<String>> {
    let folder = folder.canonicalize()?;
    let (sockets, _lock) = registry()?;
    let mut tasks = Vec::new();
    for entry in fs::read_dir(sockets)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "owner")
            && let Some((owner, _)) = owner(&path)?
            && owner.folder == folder
        {
            tasks.push(owner.task);
        }
    }
    Ok(tasks)
}

pub const NOW: &str = "legatus";
const BEFORE: &str = "legatus-before";
const NEW: &str = "legatus-new";

pub fn ours(name: &str) -> bool {
    [NOW, BEFORE, NEW].contains(&name)
}

pub fn put(own: &Path, folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let [now, before, new] = [NOW, BEFORE, NEW].map(|name| folder.join(name));
    if now.exists() && fs::read(own)? == fs::read(&now)? {
        return Ok(());
    }
    // Running images stay open across unlink. Use a new inode even when
    // rolling back, and replace the installed path with one atomic rename.
    if new.exists() {
        fs::remove_file(&new)?;
    }
    fs::copy(own, &new)?;
    if now.exists() {
        if before.exists() {
            fs::remove_file(&before)?;
        }
        fs::hard_link(&now, &before)?;
    }
    fs::rename(new, now)
}

pub fn wait_for_commands(_: &Path) -> io::Result<()> {
    Ok(())
}
pub use fs::remove_file as unlink_executable;
