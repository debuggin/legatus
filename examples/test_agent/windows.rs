use super::*;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, OpenProcess,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION, STARTUPINFOEXW, UpdateProcThreadAttribute,
};

/// Starts a program that is not in this one's job but in that of the process whose number stands in TEST_OUTSIDE.
pub fn start_outside(what: &str, file: &Path) -> io::Result<()> {
    let wide = |text: &Path| -> Vec<u16> { text.as_os_str().encode_wide().chain([0]).collect() };
    let outside = std::env::var("TEST_OUTSIDE").ok().and_then(|id| id.parse().ok()).ok_or(io::ErrorKind::NotFound)?;
    let program = std::env::current_exe()?;
    let file = std::path::absolute(file)?;
    let mut line = wide(Path::new(&format!("\"{}\" {what} \"{}\"", program.display(), file.display())));
    let done = unsafe {
        let parent = OpenProcess(PROCESS_CREATE_PROCESS, 0, outside);
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut size);
        let mut attributes = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = attributes.as_mut_ptr().cast();
        InitializeProcThreadAttributeList(list, 1, 0, &raw mut size);
        let kind = PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize;
        UpdateProcThreadAttribute(list, 0, kind, (&raw const parent).cast(), size_of_val(&parent), null_mut(), null());
        let mut how = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
        how.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        let mut made = PROCESS_INFORMATION::default();
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW;
        CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, flags, null(), null(), &raw const how.StartupInfo, &raw mut made)
    };
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}
