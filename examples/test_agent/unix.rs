use super::*;
use std::os::unix::process::CommandExt;

/// Detach before starting a child whose immediate parent then exits.
pub fn start_outside(what: &str, file: &Path) -> io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(what).arg(file).stdin(Stdio::null()).stdout(Stdio::null());
    unsafe {
        command.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    command.status().and_then(|status| if status.success() { Ok(()) } else { Err(io::Error::other(status.to_string())) })
}
