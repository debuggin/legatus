use super::Load;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{K32EnumProcesses, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ, QueryFullProcessImageNameW,
};

pub fn processes() -> Vec<u32> {
    let mut ids = vec![0u32; 1 << 16];
    let mut filled = 0;
    unsafe { K32EnumProcesses(ids.as_mut_ptr(), size_of_val(ids.as_slice()) as u32, &raw mut filled) };
    ids.truncate(filled as usize / 4);
    ids
}

pub fn load(id: u32) -> Option<(String, Load)> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, id) };
    if process.is_null() {
        return None;
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let handle = process.as_raw_handle();
    let (mut name, mut length) = ([0; 1024], 1024);
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let [mut made, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    let known = unsafe {
        QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &raw mut length) != 0
            && K32GetProcessMemoryInfo(handle, (&raw mut counters).cast(), size_of_val(&counters) as u32) != 0
            && GetProcessTimes(handle, &raw mut made, &raw mut ended, &raw mut kernel, &raw mut user) != 0
    };
    let nanoseconds = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)) * 100;
    let processor = Duration::from_nanos(nanoseconds(kernel) + nanoseconds(user));
    let memory = counters.PrivateUsage as f64 / f64::from(1 << 20);
    known.then(|| (String::from_utf16_lossy(&name[..length as usize]), Load { memory, processor }))
}
