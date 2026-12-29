//! What only Windows has: a job that holds processes together, a pipe that is open to one user, and a process that takes along nothing it is not given.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_MORE_DATA, ERROR_PIPE_BUSY, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree,
    SetHandleInformation, WAIT_FAILED,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, NMPWAIT_WAIT_FOREVER, WaitNamedPipeW};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, GetProcessTimes, INFINITE, InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

fn sure(done: i32) -> io::Result<()> {
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// The Windows job of one agent. This process alone has its handle, so Windows ends all that is in it when this process is gone, however it went.
pub struct Job(OwnedHandle);

impl Job {
    /// Puts this process into a new job. What it starts from then on is in the job too and cannot leave it by asking.
    pub fn enter() -> io::Result<Job> {
        Job::around(unsafe { GetCurrentProcess() })
    }

    fn around(process: HANDLE) -> io::Result<Job> {
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        sure(i32::from(!handle.is_null()))?;
        let job = Job(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of_val(&limits) as u32;
        sure(unsafe { SetInformationJobObject(handle, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) })?;
        sure(unsafe { AssignProcessToJobObject(handle, process) })?;
        Ok(job)
    }

    fn processes(&self) -> io::Result<Vec<u32>> {
        let mut room = 64;
        loop {
            // Two counts of 32 bits, then the process numbers.
            let mut list = vec![0usize; room + 1];
            let size = size_of_val(list.as_slice()) as u32;
            let handle = self.0.as_raw_handle();
            match sure(unsafe {
                QueryInformationJobObject(handle, JobObjectBasicProcessIdList, list.as_mut_ptr().cast(), size, null_mut())
            }) {
                Ok(()) => return Ok(list[1..=list[0] >> 32].iter().map(|id| *id as u32).collect()),
                Err(why) if why.raw_os_error() == Some(ERROR_MORE_DATA as i32) => room *= 2,
                Err(why) => return Err(why),
            }
        }
    }
}

/// All that the agent started: what is in its job, and what those started that left it. A program from the Microsoft Store leaves any job, and
/// whom it started then only its own number tells, as long as it lives. Whoever is in here is held open, so that its number stays its own.
pub struct Family<'job> {
    job: &'job Job,
    members: HashMap<u32, Member>,
}

struct Member {
    process: OwnedHandle,
    born: u64,
}

impl Family<'_> {
    pub fn of(job: &Job) -> Family<'_> {
        Family { job, members: HashMap::new() }
    }

    /// Takes in whoever is not in it yet, and gives their numbers.
    pub fn look(&mut self) -> io::Result<Vec<u32>> {
        let own = std::process::id();
        let mut new: Vec<u32> = self.job.processes()?.into_iter().filter(|id| *id != own && self.take_in(*id, 0)).collect();
        let all = with_parents()?;
        loop {
            let before = new.len();
            for (id, parent) in &all {
                // A parent is older than its child; if not, its number once was another's.
                if let Some(born) = self.members.get(parent).map(|parent| parent.born)
                    && *id != own
                    && self.take_in(*id, born)
                {
                    new.push(*id);
                }
            }
            if new.len() == before {
                return Ok(new);
            }
        }
    }

    /// False when it is there already, has ended, or was born before.
    fn take_in(&mut self, id: u32, earliest: u64) -> bool {
        if self.members.contains_key(&id) {
            return false;
        }
        let Ok(process) = process(id, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
        let Ok(born) = born(&process) else { return false };
        born >= earliest && self.members.insert(id, Member { process, born }).is_none()
    }

    /// Ends them all. Back when they are gone, with whatever they started in the meantime.
    pub fn end(&mut self) -> io::Result<()> {
        self.look()?;
        let mut new: Vec<u32> = self.members.keys().copied().collect();
        while !new.is_empty() {
            for id in &new {
                unsafe { TerminateProcess(self.members[id].process.as_raw_handle(), 1) };
            }
            for id in &new {
                wait_until_gone(&self.members[id].process)?;
            }
            new = self.look()?;
        }
        Ok(())
    }
}

/// Every process of the machine with the number of the one that started it.
fn with_parents() -> io::Result<Vec<(u32, u32)>> {
    let all = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    sure(i32::from(all != INVALID_HANDLE_VALUE))?;
    let all = unsafe { OwnedHandle::from_raw_handle(all) };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut found = Vec::new();
    let mut more = unsafe { Process32FirstW(all.as_raw_handle(), &raw mut entry) };
    while more != 0 {
        found.push((entry.th32ProcessID, entry.th32ParentProcessID));
        more = unsafe { Process32NextW(all.as_raw_handle(), &raw mut entry) };
    }
    Ok(found)
}

fn born(process: &OwnedHandle) -> io::Result<u64> {
    let [mut made, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    sure(unsafe { GetProcessTimes(process.as_raw_handle(), &raw mut made, &raw mut ended, &raw mut kernel, &raw mut user) })?;
    Ok(u64::from(made.dwHighDateTime) << 32 | u64::from(made.dwLowDateTime))
}

fn process(id: u32, rights: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | rights, 0, id) };
    sure(i32::from(!handle.is_null()))?;
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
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
pub fn join_pipe(name: &str) -> io::Result<Option<(File, OwnedHandle)>> {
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
    let served = sure(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &raw mut id) }).and_then(|()| process(id, 0));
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

/// Starts a program that lives on by itself: outside the job of whoever calls, when that job lets it go, without a console, and with these three
/// handles only. With any other one it would hold a pipe of the caller's open, and whoever reads that would wait for its end.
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
    let mut line = wide(format!("\"{}\" {argument}", program.display()));
    let mut start = |leave: u32| -> io::Result<Started> {
        let flags = leave | DETACHED_PROCESS | EXTENDED_STARTUPINFO_PRESENT;
        let mut made = PROCESS_INFORMATION::default();
        let how = &raw const how.StartupInfo;
        sure(unsafe { CreateProcessW(name.as_ptr(), line.as_mut_ptr(), null(), null(), 1, flags, null(), null(), how, &raw mut made) })?;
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

#[cfg(test)]
mod tests {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, QueryFullProcessImageNameW};

    use super::*;

    fn program(process: &OwnedHandle) -> String {
        let (mut name, mut size) = ([0; 1024], 1024);
        let known = unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &raw mut size) };
        if known == 0 { String::new() } else { String::from_utf16_lossy(&name[..size as usize]) }
    }

    #[test]
    fn a_family_holds_whom_its_members_started_outside_the_job() {
        // The child is there before its parent comes into the job, so it stays outside, as what a program from the Microsoft Store starts does.
        let mut parent = Command::new("cmd");
        parent.args(["/c", "ping -n 600 127.0.0.1"]).stdout(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        let mut parent = parent.spawn().expect("cmd runs");
        let began = Instant::now();
        let (id, child) = loop {
            let all = with_parents().expect("the processes");
            let of_parent = all.iter().filter(|(_, started_by)| *started_by == parent.id());
            let opened = of_parent.filter_map(|(id, _)| Some((*id, process(*id, PROCESS_QUERY_LIMITED_INFORMATION).ok()?)));
            if let Some(ping) = opened.into_iter().find(|(_, process)| program(process).to_lowercase().ends_with("ping.exe")) {
                break ping;
            }
            assert!(began.elapsed() < Duration::from_secs(60), "cmd did not start ping");
            std::thread::sleep(Duration::from_millis(5));
        };
        let job = Job::around(parent.as_raw_handle()).expect("a job");
        assert_eq!(job.processes().expect("its processes"), [parent.id()]);

        let mut family = Family::of(&job);
        assert!(family.look().expect("a look").contains(&id));
        // The child is still known when its parent is gone.
        parent.kill().and_then(|()| parent.wait()).expect("it ends");
        family.end().expect("an end");
        assert_eq!(unsafe { WaitForSingleObject(child.as_raw_handle(), 0) }, 0, "the child lives on");
    }
}
