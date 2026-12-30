use super::Load;
use std::fs;
use std::time::Duration;

pub fn processes() -> Vec<u32> {
    fs::read_dir("/proc").unwrap().flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
}

pub fn load(id: u32) -> Option<(String, Load)> {
    let program = fs::read_link(format!("/proc/{id}/exe")).ok()?;
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // Field 2 (comm) may itself contain spaces and closing parentheses.
    let fields: Vec<_> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let number = |field: usize| fields.get(field - 3)?.parse::<u64>().ok();
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let processor = Duration::from_secs_f64((number(14)? + number(15)?) as f64 / ticks);
    let memory = number(24)? as f64 * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64 / 1048576.;
    Some((program.to_string_lossy().into(), Load { memory, processor }))
}
