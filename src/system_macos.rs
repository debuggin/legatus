//! macOS process discovery, with a kernel exit notification registered
//! before signalling so an immediate exit cannot be missed.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

pub fn processes() -> io::Result<Vec<i32>> {
    let count = unsafe { libc::proc_listallpids(null_mut(), 0) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut ids = vec![0; count as usize];
    loop {
        let bytes = size_of_val(ids.as_slice()) as i32;
        let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        if (count as usize) < ids.len() {
            ids.truncate(count as usize);
            return Ok(ids);
        }
        ids.resize(ids.len() * 2, 0);
    }
}

pub fn marked(pid: i32, mark: &[u8]) -> bool {
    static ARG_MAX: OnceLock<usize> = OnceLock::new();
    let mut size = *ARG_MAX.get_or_init(|| unsafe { libc::sysconf(libc::_SC_ARG_MAX) }.max(0) as usize);
    let mut bytes = vec![0u8; size];
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, bytes.as_mut_ptr().cast(), &raw mut size, null_mut(), 0) } != 0 || size < 4 {
        return false;
    }
    // argc, executable path, padding, argv, then the environment. A command
    // argument spelling the variable must never count as membership.
    let argc = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as usize;
    let mut fields = bytes[4..size].split(|b| *b == 0);
    fields.next();
    super::marked(fields.skip_while(|field| field.is_empty()).skip(argc).take_while(|field| !field.is_empty()), mark)
}

pub fn end(pid: i32, belongs: impl Fn() -> bool) -> io::Result<bool> {
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return Err(io::Error::last_os_error());
    }
    let queue = unsafe { OwnedFd::from_raw_fd(queue) };
    let mut event = libc::kevent {
        ident: pid as usize,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: null_mut(),
    };
    if unsafe { libc::kevent(queue.as_raw_fd(), &raw const event, 1, null_mut(), 0, null()) } < 0 {
        return gone_or_error();
    }
    // Recheck membership after registering. Don't signal a recycled PID.
    if !belongs() {
        return Ok(false);
    }
    let now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { libc::kevent(queue.as_raw_fd(), null(), 0, &raw mut event, 1, &raw const now) } > 0 {
        return Ok(false);
    }
    if unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
        return gone_or_error();
    }
    while unsafe { libc::kevent(queue.as_raw_fd(), null(), 0, &raw mut event, 1, null()) } < 0 {
        let why = io::Error::last_os_error();
        if why.kind() != io::ErrorKind::Interrupted {
            return Err(why);
        }
    }
    Ok(true)
}

fn gone_or_error() -> io::Result<bool> {
    let why = io::Error::last_os_error();
    if why.raw_os_error() == Some(libc::ESRCH) { Ok(false) } else { Err(why) }
}
