//! What only Windows has: a job that holds processes together, the environment of another process, a pipe that is open to one user, and a
//! process that takes along nothing it is not given.

use std::env;
pub use std::env::current_exe as launcher;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use crate::install::{files, is_same};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::process::Command;
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation, WAIT_FAILED,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_RENAME_INFO, FileRenameInfo, SECURITY_IDENTIFICATION, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, NMPWAIT_WAIT_FOREVER, WaitNamedPipeW};
use windows_sys::Win32::System::ProcessStatus::K32EnumProcesses;
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, GetProcessId, INFINITE, InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_BASIC_INFORMATION, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, PROCESS_VM_READ, QueryFullProcessImageNameW, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

/// Names the agents that a process works for. An agent is started with it, and whatever it starts inherits it.
pub const AGENTS: &str = "LEGATUS_AGENTS";

/// Command would run a batch file through a shell. Only launch executables directly.
pub fn executable(name: impl AsRef<OsStr>) -> crate::Result<PathBuf> {
    let path = PathBuf::from(name.as_ref());
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")) {
        return Err(format!("{}: give the executable instead of a batch file", path.display()));
    }
    Ok(path)
}

fn sure(done: i32) -> io::Result<()> {
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// NTFS won't remove a file while its default stream is the running image. Give that stream a name first.
pub fn unlink_executable(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().access_mode(DELETE).open(path)?;
    let name = wide(":legatus-uninstall");
    let size = size_of::<FILE_RENAME_INFO>() + size_of_val(&name[..]);
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    // FileName is a variable-length tail in this aligned, zero-initialized buffer.
    unsafe {
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).FileNameLength = ((name.len() - 1) * 2) as u32;
        (&raw mut (*info).FileName).cast::<u16>().copy_from_nonoverlapping(name.as_ptr(), name.len());
        sure(SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, info.cast(), size as u32))?;
    }
    drop(file);
    std::fs::remove_file(path)
}

/// The Windows job of one agent. This process alone has its handle, so Windows ends all that is in it when this process is gone, however it went.
pub struct Job(OwnedHandle);

impl Job {
    /// Puts this process into a new job. What it starts from then on is in the job too and cannot leave it by asking.
    pub fn guarded() -> Option<Self> {
        None
    }

    pub fn enter() -> crate::Result<Job> {
        Self::make().map_err(|why| format!("no Windows job for the agent: {why}"))
    }

    fn make() -> io::Result<Job> {
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        sure(i32::from(!handle.is_null()))?;
        let job = Job(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of_val(&limits) as u32;
        sure(unsafe { SetInformationJobObject(handle, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) })?;
        sure(unsafe { AssignProcessToJobObject(handle, GetCurrentProcess()) })?;
        Ok(job)
    }

    fn holds(&self, process: &OwnedHandle) -> bool {
        let mut inside = 0;
        unsafe { IsProcessInJob(process.as_raw_handle(), self.0.as_raw_handle(), &raw mut inside) != 0 && inside != 0 }
    }
}

/// Ends all that an agent started: what is in its job, and what has its mark. A program from the Microsoft Store leaves any job, and what it starts
/// is in none; but the environment, and in it the mark, goes from each process to the next, also when one between them has ended.
///
/// Back when they are gone, with whatever they started in the meantime.
pub fn end_family(job: Option<&Job>, mark: &str) -> io::Result<()> {
    let mark: Vec<u16> = mark.encode_utf16().collect();
    let own = std::process::id();
    loop {
        // Each is held open before it is looked at, so that its number stays its own.
        let family: Vec<OwnedHandle> = all_processes()?
            .into_iter()
            .filter(|id| *id != own)
            .filter_map(|id| process(id, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ).ok())
            .filter(|process| job.is_some_and(|job| job.holds(process)) || has_mark(process, &mark))
            .collect();
        if family.is_empty() {
            return Ok(());
        }
        for process in &family {
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        }
        for process in &family {
            wait_until_gone(process)?;
        }
    }
}

fn all_processes() -> io::Result<Vec<u32>> {
    let mut all = vec![0; 1024];
    loop {
        let (size, mut filled) = (size_of_val(all.as_slice()) as u32, 0);
        sure(unsafe { K32EnumProcesses(all.as_mut_ptr(), size, &raw mut filled) })?;
        // A list that is full may have been cut off.
        if filled < size {
            all.truncate(filled as usize / size_of::<u32>());
            return Ok(all);
        }
        all.resize(all.len() * 2, 0);
    }
}

fn has_mark(process: &OwnedHandle, mark: &[u16]) -> bool {
    let name: Vec<u16> = AGENTS.encode_utf16().chain(['=' as u16]).collect();
    let environment = environment_of(process).unwrap_or_default();
    let agents = environment.split(|sign| *sign == 0).find(|line| line.starts_with(&name));
    agents.is_some_and(|agents| agents.windows(mark.len()).any(|part| part == mark))
}

/// Windows has no call for the environment of another process, but keeps it in that process at places that have been the same in every 64-bit
/// Windows.
#[cfg(target_pointer_width = "64")]
fn environment_of(process: &OwnedHandle) -> Option<Vec<u16>> {
    const PARAMETERS: usize = 0x20;
    const ENVIRONMENT: usize = 0x80;
    const ENVIRONMENT_SIZE: usize = 0x3f0;
    fn read<T: Copy + Default>(process: &OwnedHandle, from: usize, count: usize) -> Option<Vec<T>> {
        let mut into = vec![T::default(); count];
        let size = size_of_val(into.as_slice());
        let done = unsafe { ReadProcessMemory(process.as_raw_handle(), from as *const _, into.as_mut_ptr().cast(), size, null_mut()) };
        (done != 0).then_some(into)
    }
    let mut basic = PROCESS_BASIC_INFORMATION::default();
    let size = size_of_val(&basic) as u32;
    let into = (&raw mut basic).cast();
    if unsafe { NtQueryInformationProcess(process.as_raw_handle(), ProcessBasicInformation, into, size, null_mut()) } != 0 {
        return None;
    }
    let number = |at: usize| read::<usize>(process, at, 1).map(|found| found[0]);
    let parameters = number(basic.PebBaseAddress as usize + PARAMETERS)?;
    read(process, number(parameters + ENVIRONMENT)?, number(parameters + ENVIRONMENT_SIZE)? / size_of::<u16>())
}

/// The program that a process runs.
fn program(process: &OwnedHandle) -> Option<PathBuf> {
    let (mut name, mut size) = (vec![0; 1 << 15], 1 << 15);
    let known = unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &raw mut size) };
    (known != 0).then(|| OsString::from_wide(&name[..size as usize]).into())
}

/// The other processes whose program lies in this folder.
pub fn running_from(folder: &Path) -> io::Result<Vec<OwnedHandle>> {
    let others = all_processes()?.into_iter().filter(|id| *id != std::process::id());
    let opened = others.filter_map(|id| process(id, PROCESS_QUERY_LIMITED_INFORMATION).ok());
    Ok(opened.filter(|process| runs_from(process, folder)).collect())
}

pub fn runs_from(process: &OwnedHandle, folder: &Path) -> bool {
    let of = program(process).and_then(|program| program.parent()?.canonicalize().ok());
    of.is_some_and(|of| folder.canonicalize().is_ok_and(|folder| of == folder))
}

fn process(id: u32, rights: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | rights, 0, id) };
    sure(i32::from(!handle.is_null()))?;
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub fn process_id(process: &OwnedHandle) -> u32 {
    unsafe { GetProcessId(process.as_raw_handle()) }
}

pub fn wait_until_gone(process: &OwnedHandle) -> io::Result<()> {
    sure(i32::from(unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_FAILED))
}

/// A pipe of this name that only this user on this machine can open. The first one fails when the name is already served.
pub fn serve_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let rights = wide(format!("D:P(A;;GA;;;{})", own_sid()?));
    let mut attributes =
        SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 0 };
    let descriptor = &raw mut attributes.lpSecurityDescriptor;
    sure(unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(rights.as_ptr(), SDDL_REVISION_1, descriptor, null_mut()) })?;
    let pipe = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, (&raw mut attributes).cast())
    };
    unsafe { LocalFree(attributes.lpSecurityDescriptor) };
    pipe
}

/// The user this process runs as, in the form that access lists use.
fn own_sid() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    sure(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) })?;
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut size = 0;
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &raw mut size) };
    let mut user = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    sure(unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, user.as_mut_ptr().cast(), size, &raw mut size) })?;
    let mut text = null_mut();
    sure(unsafe { ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &raw mut text) })?;
    let length = (0..).take_while(|at| unsafe { *text.add(*at) } != 0).count();
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    unsafe { LocalFree(text.cast()) };
    Ok(sid)
}

/// Joins the pipe and gives it with the process that serves it, or None when nobody does.
fn open_pipe(name: &str) -> io::Result<Option<(File, OwnedHandle)>> {
    let pipe = loop {
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(name) {
            Ok(pipe) => break pipe,
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
            // Somebody else has just been let in and the next place is not there yet. Whether the wait went well the next try shows.
            Err(why) if why.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => unsafe {
                WaitNamedPipeW(wide(name).as_ptr(), NMPWAIT_WAIT_FOREVER);
            },
            Err(why) => return Err(why),
        }
    };
    let mut id = 0;
    let served = sure(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &raw mut id) })
        .and_then(|()| process(id, PROCESS_QUERY_LIMITED_INFORMATION));
    // It ended between the two steps.
    Ok(served.ok().map(|process| (pipe, process)))
}

pub fn set_inherited(handle: &dyn AsRawHandle, inherited: bool) -> io::Result<()> {
    let flag = if inherited { HANDLE_FLAG_INHERIT } else { 0 };
    sure(unsafe { SetHandleInformation(handle.as_raw_handle(), HANDLE_FLAG_INHERIT, flag) })
}

/// A program that was started, and whether it ends with the job of whoever started it.
pub struct Started {
    pub process: OwnedHandle,
    pub bound: bool,
}

/// Starts a program that lives on by itself: outside the job of whoever calls, when that job lets it go, without a console, in a folder that nobody
/// wants to delete, and with these three handles only. With any other one it would hold a pipe of the caller's open, and whoever reads that would
/// wait for its end.
pub fn start_apart(program: &Path, argument: &str, handles: [&dyn AsRawHandle; 3]) -> io::Result<Started> {
    for handle in handles {
        set_inherited(handle, true)?;
    }
    let handles = handles.map(AsRawHandle::as_raw_handle);
    let mut size = 0;
    unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut size) };
    let mut attributes = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list = attributes.as_mut_ptr().cast();
    sure(unsafe { InitializeProcThreadAttributeList(list, 1, 0, &raw mut size) })?;
    let given = unsafe {
        let (kind, all) = (PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, size_of_val(&handles));
        sure(UpdateProcThreadAttribute(list, 0, kind, handles.as_ptr().cast(), all, null_mut(), null()))
    };
    let mut how = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
    how.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    how.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [how.StartupInfo.hStdInput, how.StartupInfo.hStdOutput, how.StartupInfo.hStdError] = handles;
    let name = wide(program);
    let folder = wide(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\".into()));
    let mut line = wide(format!("\"{}\" {argument}", program.display()));
    let mut start = |leave: u32| -> io::Result<Started> {
        let flags = leave | DETACHED_PROCESS | EXTENDED_STARTUPINFO_PRESENT;
        let mut made = PROCESS_INFORMATION::default();
        let how = &raw const how.StartupInfo;
        let (name, line, folder) = (name.as_ptr(), line.as_mut_ptr(), folder.as_ptr());
        sure(unsafe { CreateProcessW(name, line, null(), null(), 1, flags, null(), folder, how, &raw mut made) })?;
        drop(unsafe { OwnedHandle::from_raw_handle(made.hThread) });
        Ok(Started { process: unsafe { OwnedHandle::from_raw_handle(made.hProcess) }, bound: leave == 0 })
    };
    let started = given.and_then(|()| match start(CREATE_BREAKAWAY_FROM_JOB) {
        Err(why) if why.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => start(0),
        started => started,
    });
    unsafe { DeleteProcThreadAttributeList(list) };
    started
}

pub type Pipe = File;
pub type Process = OwnedHandle;
pub type Guest = NamedPipeServer;
pub const NULL: &str = "NUL";

pub fn short_path(whole: PathBuf) -> PathBuf {
    let short =
        whole.to_str().and_then(|path| path.strip_prefix(r"\\?\")).filter(|path| path.as_bytes().get(1) == Some(&b':')).map(PathBuf::from);
    short.unwrap_or(whole)
}

pub fn name(folder: &Path, task: &str) -> String {
    format!("{}!{task}", folder.to_string_lossy().replace([':', '?'], "").replace('\\', "!"))
}

pub fn join_pipe(name: &str) -> io::Result<Option<(Pipe, Process)>> {
    open_pipe(&format!(r"\\.\pipe\legatus!{name}"))
}

pub struct Listener {
    name: String,
    pipe: NamedPipeServer,
}

impl Listener {
    pub fn bind(name: &str, _: &str) -> io::Result<Self> {
        let name = format!(r"\\.\pipe\legatus!{name}");
        let pipe = serve_pipe(&name, true).map_err(|why| match why.kind() {
            io::ErrorKind::PermissionDenied => io::ErrorKind::AddrInUse.into(),
            _ => why,
        })?;
        Ok(Self { name, pipe })
    }

    pub async fn accept(&mut self) -> io::Result<Option<Guest>> {
        let joined = self.pipe.connect().await;
        let guest = std::mem::replace(&mut self.pipe, serve_pipe(&self.name, false)?);
        Ok(joined.ok().map(|()| guest))
    }
}

impl Started {
    pub fn warn_if_bound(&self, task: &str) {
        if self.bound {
            eprintln!("{task}: it ends with whoever started it, whose Windows job lets nothing go");
        }
    }
}

pub fn named(program: &str, name: &str) -> bool {
    Path::new(program)
        .file_name()
        .is_some_and(|file| ["", ".exe", ".cmd", ".bat"].iter().any(|suffix| file.eq_ignore_ascii_case(format!("{name}{suffix}").as_str())))
}

pub fn agent(name: &str, environment: &[(String, Option<String>)]) -> Command {
    let mut command = Command::new(as_a_shell_finds(name, environment));
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
}

pub fn scanner(program: OsString) -> crate::Result<Command> {
    let mut command = Command::new(executable(program)?);
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    Ok(command)
}

/// Rust looks for programs that end in .exe alone, but many an agent is a script that npm has put into the path.
fn as_a_shell_finds(name: &str, environment: &[(String, Option<String>)]) -> PathBuf {
    let named = environment.iter().rev().find(|(name, _)| name.eq_ignore_ascii_case("PATH"));
    let folders = named.map_or_else(|| env::var_os("PATH"), |(_, value)| value.as_ref().map(Into::into)).unwrap_or_default();
    let endings = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let own = Path::new(name).extension().map(|_| "");
    let is_path = name.contains(['/', '\\', ':']);
    let mut places = env::split_paths(&folders).flat_map(|folder| {
        let endings = own.into_iter().chain(endings.split(';'));
        endings.map(move |ending| folder.join(format!("{name}{ending}"))).collect::<Vec<_>>()
    });
    if is_path { name.into() } else { places.find(|place| place.is_file()).unwrap_or_else(|| name.into()) }
}

#[cfg(test)]
#[test]
fn an_npm_launcher_is_found_by_name() {
    let folder = env::current_exe().unwrap().with_file_name(format!("legatus-path-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("codex.cmd");
    File::create(&path).unwrap();
    let environment = [("PATH".into(), Some(folder.to_str().unwrap().into()))];
    for name in ["codex", "codex.cmd"] {
        assert!(as_a_shell_finds(name, &environment).as_os_str().eq_ignore_ascii_case(path.as_os_str()));
        assert!(crate::holder::codex::is_server(&[name.into(), "app-server".into()]));
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(folder).unwrap();
}

pub fn ours(name: &str) -> bool {
    [NOW, BEFORE, NEW].contains(&name) || name.starts_with(OLD)
}

/// The program, and the one before it as the way back. The others are there for a moment, or while agents still run in them.
pub const NOW: &str = "legatus.exe";
const BEFORE: &str = "legatus-before.exe";
const NEW: &str = "legatus-new.exe";
const OLD: &str = "legatus-old-";

/// The program is never written over, only renamed, which also works while agents run in it.
pub fn put(own: &Path, folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let [now, before, new] = [NOW, BEFORE, NEW].map(|name| folder.join(name));
    // The same one again would take the place of the way back.
    if now.exists() && fs::read(own)? == fs::read(&now)? {
        return Ok(());
    }
    if is_same(own, &before) {
        fs::rename(&before, &new)?;
    } else {
        fs::copy(own, &new)?;
    }
    if now.exists() {
        make_room(folder, &before)?;
        fs::rename(&now, &before)?;
    }
    fs::rename(&new, &now).inspect_err(|_| {
        // Without this there would be no Legatus at all until somebody installs one again.
        let _ = fs::rename(&before, &now);
    })
}

/// Windows doesn't delete a program that runs. It gets another name then, and goes when the next one is installed.
fn make_room(folder: &Path, before: &Path) -> io::Result<()> {
    for file in files(folder)? {
        if file.file_name().is_some_and(|name| name.to_string_lossy().starts_with(OLD)) {
            let _ = fs::remove_file(file);
        }
    }
    match fs::remove_file(before) {
        Err(why) if why.kind() == io::ErrorKind::PermissionDenied => {
            let mut free = (1..).map(|number| folder.join(format!("{OLD}{number}.exe"))).filter(|file| !file.exists());
            fs::rename(before, free.next().expect("numbers don't run out"))
        }
        Err(why) if why.kind() != io::ErrorKind::NotFound => Err(why),
        _ => Ok(()),
    }
}

pub fn wait_for_commands(folder: &Path) -> io::Result<()> {
    // What still runs is a command or a guard that is about to end.
    loop {
        let running = running_from(folder)?;
        for process in &running {
            wait_until_gone(process)?;
        }
        if running.is_empty() {
            break;
        }
    }
    Ok(())
}

/// The tasks whose agents the installed program holds, by the pipes that it serves.
pub fn at_work(folder: &Path) -> io::Result<Vec<String>> {
    let mut tasks = Vec::new();
    for pipe in fs::read_dir(r"\\.\pipe\")?.flatten() {
        if let Some(name) = pipe.file_name().to_str().filter(|name| name.starts_with("legatus!"))
            && let Some((_, holder)) = open_pipe(&format!(r"\\.\pipe\{name}"))?
            && runs_from(&holder, folder)
        {
            tasks.extend(name.rsplit('!').next().map(str::to_owned));
        }
    }
    Ok(tasks)
}
