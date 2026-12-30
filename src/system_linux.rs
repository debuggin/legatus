//! Linux process discovery and termination. A pidfd stays with its process
//! even when the kernel has handed its numeric PID to somebody else.
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

pub fn processes() -> io::Result<Vec<i32>> {
    fs::read_dir("/proc")?
        .map(|entry| Ok(entry?.file_name().to_str().and_then(|name| name.parse().ok())))
        .filter_map(Result::transpose)
        .collect()
}

pub fn marked(pid: i32, mark: &[u8]) -> bool {
    fs::read(format!("/proc/{pid}/environ")).is_ok_and(|data| super::marked(data.split(|b| *b == 0), mark))
}

pub fn end(pid: i32, belongs: impl Fn() -> bool) -> io::Result<bool> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return gone_or_error();
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let mut event = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // A zombie can still be listed as a member of our session. Its parent's
    // wait is independent of ours, and there is nothing left to signal.
    if !belongs() || unsafe { libc::poll(&raw mut event, 1, 0) } > 0 {
        return Ok(false);
    }
    if unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), libc::SIGKILL, std::ptr::null::<libc::siginfo_t>(), 0) } < 0 {
        return gone_or_error();
    }
    while unsafe { libc::poll(&raw mut event, 1, -1) } < 0 {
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
