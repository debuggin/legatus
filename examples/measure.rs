//! Measures legatus with the test agent, so that no model's time is in it: `cargo build --release --all-targets`, then
//! `target/release/examples/measure`. Every agent works in a folder of its own beside this program, which goes at the end.

use std::fs;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{K32EnumProcesses, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ, QueryFullProcessImageNameW,
};

struct Place {
    legatus: PathBuf,
    agent: PathBuf,
    folder: PathBuf,
}

impl Place {
    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.legatus);
        command.args(arguments).current_dir(&self.folder).env("LEGATUS_HOME", self.folder.join("home")).stdin(Stdio::null());
        command
    }

    fn run(&self, arguments: &[&str]) -> String {
        said(&self.command(arguments).output().expect("legatus runs"))
    }

    fn start(&self, task: &str, words: &str) {
        self.run(&["start", task, words, "--", self.agent.to_str().expect("a path"), "quick"]);
    }

    fn holder(&self, task: &str) -> Load {
        let record = fs::read(self.folder.join("home").join(format!("{task}.json"))).expect("a record");
        let record: serde_json::Value = serde_json::from_slice(&record).expect("JSON");
        load(record["holder"].as_u64().expect("a number") as u32).expect("it runs").1
    }

    /// Holders and guards together.
    fn all(&self) -> Vec<Load> {
        let mut ids = vec![0u32; 1 << 16];
        let mut filled = 0;
        unsafe { K32EnumProcesses(ids.as_mut_ptr(), size_of_val(ids.as_slice()) as u32, &raw mut filled) };
        let of_ours = |id: &u32| load(*id).filter(|(program, _)| program.to_lowercase() == self.legatus.to_string_lossy().to_lowercase());
        ids[..filled as usize / 4].iter().filter_map(of_ours).map(|(_, load)| load).collect()
    }
}

fn said(output: &Output) -> String {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[derive(Clone, Copy)]
struct Load {
    /// Memory that is this process's alone.
    memory: f64,
    processor: Duration,
}

fn load(id: u32) -> Option<(String, Load)> {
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

/// The middle one and the longest, in milliseconds.
fn times(mut times: Vec<f64>) -> String {
    times.sort_by(f64::total_cmp);
    format!("{:.0} ms, at most {:.0} ms", times[times.len() / 2], times[times.len() - 1])
}

fn milliseconds(began: Instant) -> f64 {
    began.elapsed().as_secs_f64() * 1000.0
}

fn now() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).expect("after 1970").as_micros() as f64 / 1000.0
}

/// Every command one after the other, with nobody else at work.
fn alone(place: &Place) {
    let [mut start, mut say, mut arrive, mut wait, mut stop] = [const { Vec::new() }; 5];
    for _ in 0..30 {
        let began = Instant::now();
        place.start("one", "work");
        start.push(milliseconds(began));
        let (began, time) = (Instant::now(), now());
        place.run(&["say", "one", "when"]);
        say.push(milliseconds(began));
        let answered: f64 = place.run(&["wait", "one"]).parse::<f64>().expect("a time") / 1000.0;
        arrive.push(answered - time);

        place.start("one", "work");
        let waits = place.command(&["wait", "one"]).stdout(Stdio::piped()).spawn().expect("legatus runs");
        place.run(&["say", "one", "when"]);
        let answered: f64 = said(&waits.wait_with_output().expect("it ends")).parse::<f64>().expect("a time") / 1000.0;
        wait.push(now() - answered);

        place.start("one", "work");
        let began = Instant::now();
        place.run(&["stop", "one"]);
        stop.push(milliseconds(began));
    }
    println!("start, until it is back: {}", times(start));
    println!("say, until the agent has the words: {}", times(arrive));
    println!("say, until it is back: {}", times(say));
    println!("wait, from the agent's answer until it is back: {}", times(wait));
    println!("stop, until it is back: {}", times(stop));
}

fn at_rest(place: &Place) {
    place.start("one", "work");
    let (before, all) = (place.holder("one"), place.all());
    thread::sleep(Duration::from_secs(20));
    let after = place.holder("one");
    let memory: f64 = all.iter().map(|load| load.memory).sum();
    println!("a holder at rest: {:.1} MB, its guard {:.1} MB", before.memory, memory - before.memory);
    println!("processor time of a holder in 20 s of rest: {} ms", (after.processor - before.processor).as_millis());
    place.run(&["stop", "one"]);
}

/// All at once, each command a process of its own.
fn many(place: &Place, count: usize) {
    let tasks: Vec<String> = (0..count).map(|number| format!("many-{number}")).collect();
    let at_once = |run: &(dyn Fn(&str) + Sync)| {
        let began = Instant::now();
        thread::scope(|scope| {
            for task in &tasks {
                scope.spawn(move || run(task));
            }
        });
        milliseconds(began)
    };
    let start = at_once(&|task| place.start(task, "work"));
    let say = at_once(&|task| drop(place.run(&["say", task, "more"])));
    let all = place.all();
    let memory: f64 = all.iter().map(|load| load.memory).sum();
    let stop = at_once(&|task| drop(place.run(&["stop", task])));
    println!("{count} agents at once: all started after {start:.0} ms, all have words after {say:.0} ms, all stopped after {stop:.0} ms");
    println!("    their {} holders and guards: {memory:.0} MB together", all.len());
}

fn long(place: &Place, updates: usize) {
    place.start("one", "work");
    let before = place.holder("one");
    place.run(&["stop", "one"]);
    let began = Instant::now();
    place.start("one", &format!("flood {updates}"));
    let log = place.folder.join("home/one.log");
    let mut last = place.holder("one");
    let (mut most, mut half) = (before.memory, None);
    let whole = updates as u64 * 190;
    while let Some(now) = still(place) {
        (last, most) = (now, most.max(now.memory));
        if half.is_none() && fs::metadata(&log).is_ok_and(|log| log.len() > whole / 2) {
            half = Some((began.elapsed(), now.processor));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let (took, size) = (began.elapsed(), fs::metadata(&log).expect("a log").len() as f64 / 1e9);
    println!(
        "a turn of {updates} updates: {:.0} s, log {size:.2} GB, holder {:.1} MB before, {most:.1} MB at most",
        took.as_secs_f64(),
        before.memory
    );
    println!("    processor time of the holder: {:.1} microseconds for each update", last.processor.as_secs_f64() * 1e6 / updates as f64);
    if let Some((time, processor)) = half {
        println!("    at half of the log: {:.0} s, {:.0} s of the processor", time.as_secs_f64(), processor.as_secs_f64());
    }
    let began = Instant::now();
    place.run(&["wait", "one"]);
    println!("    wait after it: {:.0} ms", milliseconds(began));
    let mut reads = Vec::new();
    for _ in 0..30 {
        let began = Instant::now();
        place.run(&["read", "one"]);
        reads.push(milliseconds(began));
    }
    println!("    read after it: {}", times(reads));
}

fn still(place: &Place) -> Option<Load> {
    let record = fs::read(place.folder.join("home/one.json")).ok()?;
    let record: serde_json::Value = serde_json::from_slice(&record).ok()?;
    if record["open"] == false {
        return None;
    }
    load(record["holder"].as_u64()? as u32).map(|(_, load)| load)
}

fn main() {
    let own = std::env::current_exe().expect("a path");
    let examples = own.parent().expect("a folder");
    let folder = examples.join(format!("measure-{}", std::process::id()));
    fs::create_dir_all(folder.join("home")).expect("a folder");
    let legatus = examples.parent().expect("a folder").join("legatus.exe");
    let place = Place { legatus, agent: examples.join("test_agent.exe"), folder };
    let updates = std::env::args().nth(1).map_or(5_000_000, |count| count.parse().expect("the number of updates in the long turn"));
    alone(&place);
    at_rest(&place);
    many(&place, 10);
    many(&place, 50);
    long(&place, updates);
    fs::remove_dir_all(&place.folder).expect("the folder goes");
}
