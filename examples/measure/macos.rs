use super::Load;
use std::time::Duration;

pub fn processes() -> Vec<u32> {
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    assert!(count > 0);
    let mut ids = vec![0; count as usize];
    loop {
        let bytes = size_of_val(ids.as_slice()) as i32;
        let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), bytes) };
        assert!(count > 0);
        if (count as usize) < ids.len() {
            ids.truncate(count as usize);
            return ids;
        }
        ids.resize(ids.len() * 2, 0);
    }
}

pub fn load(id: u32) -> Option<(String, Load)> {
    let mut name = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let size = unsafe { libc::proc_pidpath(id as i32, name.as_mut_ptr().cast(), name.len() as u32) };
    if size <= 0 {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let bytes = size_of_val(&info) as i32;
    if unsafe { libc::proc_pidinfo(id as i32, libc::PROC_PIDTASKINFO, 0, info.as_mut_ptr().cast(), bytes) } != bytes {
        return None;
    }
    let info = unsafe { info.assume_init() };
    let memory = info.pti_resident_size as f64 / 1048576.;
    let processor = Duration::from_nanos(info.pti_total_user + info.pti_total_system);
    Some((String::from_utf8_lossy(&name[..size as usize]).into(), Load { memory, processor }))
}
