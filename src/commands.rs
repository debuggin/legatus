//! Commands that speak to the holder of an agent or consult its record.

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::OwnedHandle;
use std::time::SystemTime;

use crate::Result;
use crate::holder::{Order, Report, Request};
use crate::record::{Place, Recent, Record};
use crate::system_windows as system;

/// The holder of a task's agent, joined.
struct Holder {
    pipe: File,
    process: OwnedHandle,
}

impl Holder {
    fn join(place: &Place) -> Result<Option<Holder>> {
        let joined = system::join_pipe(&place.pipe()).map_err(|why| format!("the holder cannot be joined: {why}"))?;
        Ok(joined.map(|(pipe, process)| Holder { pipe, process }))
    }

    /// Sends the request. When that fails the holder is ending, which its caller waits for in any case.
    fn ask(&mut self, request: &Request) -> bool {
        let line = serde_json::to_string(request).expect("a request is JSON") + "\n";
        self.pipe.write_all(line.as_bytes()).is_ok()
    }

    /// Whether the agent has the words. If not, the holder is ending.
    fn say(&mut self, words: &str, files: Option<&str>) -> Result<bool> {
        let request = match files {
            Some(files) => Request::SayFiles(words.into(), files.into()),
            None => Request::Say(words.into()),
        };
        let mut reply = String::new();
        if !self.ask(&request) || !matches!(BufReader::new(&self.pipe).read_line(&mut reply), Ok(1..)) {
            return Ok(false);
        }
        if reply == "\n" { Ok(true) } else { Err(reply.trim_end().into()) }
    }

    /// Lets go of the pipe first: as long as anybody holds an end of it, no next holder can serve its name.
    fn until_gone(self) -> Result<()> {
        drop(self.pipe);
        until_gone(&self.process)
    }
}

fn until_gone(process: &OwnedHandle) -> Result<()> {
    system::wait_until_gone(process).map_err(|why| format!("the holder cannot be waited for: {why}"))
}

/// A closed pipe, as behind `legatus wait TASK | head -1`, is no reason to panic.
pub fn print(line: &str) -> Result<()> {
    writeln!(io::stdout(), "{line}").map_err(|why| why.to_string())
}

/// Starts a holder. Back with the conversation and the holder's process when the agent has the words.
fn launch(place: &Place, order: &Order) -> Result<(String, OwnedHandle)> {
    let told = |why: io::Error| format!("the holder could not be started: {why}");
    let program = env::current_exe().map_err(told)?;
    let errors = OpenOptions::new().create(true).append(true).open(place.file("err")).map_err(told)?;
    let (input, mut to) = io::pipe().map_err(told)?;
    let (from, output) = io::pipe().map_err(told)?;
    let started = system::start_apart(&program, "hold", [&input, &output, &errors]).map_err(told)?;
    drop((input, output));
    let order_line = serde_json::to_string(order).expect("an order is JSON") + "\n";
    to.write_all(order_line.as_bytes()).map_err(told)?;
    let mut report = String::new();
    BufReader::new(from).read_line(&mut report).map_err(told)?;
    let report: Report =
        serde_json::from_str(&report).map_err(|_| format!("the holder ended without a word, see {}", place.file("err").display()))?;
    let session = report?;
    if started.bound && order.words.is_some() {
        eprintln!("{}: it ends with whoever started it, whose Windows job lets nothing go", order.task);
    }
    Ok((session, started.process))
}

/// Takes up the conversation again, with the words or, without any, to end its open turn.
fn again(place: &Place, kept: Record, words: Option<&str>, files: Option<&str>) -> Result<(String, OwnedHandle)> {
    let order = Order {
        files: files.map(Into::into),
        chat: kept.chat,
        task: place.task().into(),
        agent: kept.agent,
        client_name: kept.client_name,
        folder: kept.folder,
        session: Some(kept.session),
        options: kept.options,
        environment: kept.environment,
        words: words.map(Into::into),
    };
    launch(place, &order)
}

/// Waits until no holder is left and ends the turn that one has left open: an agent that was cut off still believes that it works, and might take
/// that up again one day. Whoever comes first does it, and the others wait for that. Gives the record as it is then.
pub fn settle(place: &Place) -> Result<Option<Record>> {
    loop {
        if let Some(holder) = Holder::join(place)? {
            holder.until_gone()?;
        }
        let Some(kept) = place.read()?.filter(|kept| kept.open) else { return place.read() };
        match again(place, kept, None, None) {
            Ok((_, holder)) => until_gone(&holder)?,
            Err(_) if Holder::join(place)?.is_some() => continue,
            Err(why) => eprintln!("{}: its open turn could not be ended: {why}", place.task()),
        }
        return place.read();
    }
}

/// Whether the turn is open and nobody is there who could end it.
pub fn is_left_open(place: &Place) -> bool {
    matches!(place.read(), Ok(Some(Record { open: true, .. }))) && matches!(Holder::join(place), Ok(None))
}

fn unknown(task: &str) -> String {
    format!("{task}: no agent has worked on it")
}

/// What is said of an agent at its start and stays with it.
#[derive(Default)]
pub struct Settings<'a> {
    pub client_name: Option<&'a str>,
    pub files: Option<String>,
    pub chat: Option<crate::api::Chat>,
    pub session: Option<&'a str>,
    pub options: Vec<(String, String)>,
    pub environment: Vec<(String, Option<String>)>,
}

pub fn start(task: &str, settings: Settings, words: &str, agent: &[&str]) -> Result<()> {
    let place = Place::of(task)?;
    if Holder::join(&place)?.is_some() {
        return Err(format!("{task}: its agent runs already; say gives it words"));
    }
    if is_left_open(&place) && settle(&place)?.is_some_and(|old| old.open) {
        eprintln!("{task}: the conversation it had before keeps an open turn, and is forgotten here");
    }
    let order = Order {
        files: settings.files,
        chat: settings.chat,
        task: task.into(),
        agent: agent.iter().map(|part| (*part).to_owned()).collect(),
        client_name: settings.client_name.map(Into::into),
        folder: env::current_dir().map_err(|why| why.to_string())?,
        session: settings.session.map(Into::into),
        options: settings.options,
        environment: settings.environment,
        words: Some(words.into()),
    };
    let (session, process) = launch(&place, &order).map_err(|why| format!("{task}: {why}"))?;
    if order.chat.is_some_and(|chat| chat.batch.is_some()) {
        until_gone(&process)?;
        return print(&format!("{task}: submitted batch {session}"));
    }
    print(&format!("{task}: it works, session {session}"))
}

/// A read never settles an open turn. If the holder ends in the middle of the reply, its record has the last word.
pub fn read(task: &str) -> Result<()> {
    let place = Place::of(task)?;
    if let Some(mut holder) = Holder::join(&place)? {
        // A holder from before read logs an unknown request and closes only the visitor's pipe.
        // Check its own record, since a new holder may still be opening a turn under a reused name.
        let Some(record) = place.read()?.filter(|r| r.holder == system::process_id(&holder.process)) else {
            return print(&format!("{task}: at work, waiting for the turn to start"));
        };
        if record.recent.is_none() {
            return print(&format!("{task}: at work, this holder predates read"));
        }
        let mut line = String::new();
        if holder.ask(&Request::Read) && matches!(BufReader::new(&holder.pipe).read_line(&mut line), Ok(1..)) && line.ends_with('\n') {
            let recent = serde_json::from_str(&line).map_err(|why| format!("{task}: invalid reply: {why}"))?;
            return show(task, "at work", recent);
        }
        drop(holder);
        if Holder::join(&place)?.is_some() {
            return print(&format!("{task}: at work, no reply to read"));
        }
    }
    let record = place.read()?.ok_or_else(|| unknown(task))?;
    if record.chat.as_ref().is_some_and(|chat| chat.batch.is_some()) {
        return Err(format!("{task}: use wait to collect the batch"));
    }
    show(task, "ended", record.recent())
}

fn show(task: &str, status: &str, recent: Recent) -> Result<()> {
    for message in [&recent.older, &recent.latest] {
        if !message.is_empty() {
            print(message)?;
        }
    }
    if recent.since == SystemTime::UNIX_EPOCH {
        return print(&format!("{task}: {status}, no time recorded"));
    }
    let seconds = recent.since.elapsed().unwrap_or_default().as_secs();
    print(&format!("{task}: {status}, {} without a message", duration(seconds)))
}

fn duration(seconds: u64) -> String {
    let (number, unit) = match seconds {
        0..60 => (seconds, "second"),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {unit}{plural}")
}

pub fn say(task: &str, parts: &[&str]) -> Result<()> {
    let place = Place::of(task)?;
    let (words, files) = if let Some(at) = parts.iter().position(|part| *part == "--files")
        && place.read()?.is_some_and(|record| record.chat.is_some())
    {
        (parts[..at].join(" "), crate::api::files(&parts[at + 1..])?)
    } else {
        (parts.join(" "), None)
    };
    loop {
        if let Some(mut holder) = Holder::join(&place)? {
            if holder.say(&words, files.as_deref())? {
                return print(&format!("{task}: it has the words"));
            }
            holder.until_gone()?;
        }
        let kept = place.read()?.ok_or_else(|| unknown(task))?;
        if kept.chat.as_ref().is_some_and(|chat| chat.batch.is_some()) {
            return Err(format!("{task}: a batch cannot take more messages"));
        }
        match again(&place, kept, Some(&words), files.as_deref()) {
            Ok((session, _)) => return print(&format!("{task}: it had ended and works again, session {session}")),
            // Somebody else has just taken it up again, and that one gets the words.
            Err(_) if Holder::join(&place)?.is_some() => {}
            Err(why) => return Err(format!("{task}: {why}")),
        }
    }
}

pub fn wait(task: &str) -> Result<()> {
    let place = Place::of(task)?;
    if place.read()?.is_some_and(|record| record.chat.is_some())
        && let Some(mut holder) = Holder::join(&place)?
    {
        if holder.ask(&Request::Wait) {
            for line in BufReader::new(&holder.pipe).lines().map_while(std::result::Result::ok) {
                eprintln!("{task}: {line}");
            }
        }
        holder.until_gone()?;
    }
    let mut kept = settle(&place)?.ok_or_else(|| unknown(task))?;
    if kept.pending_batch() {
        kept = crate::api::batch::collect(&place, &kept)?;
    }
    for note in &kept.notes {
        eprintln!("{task}: {note}");
    }
    if !kept.words.is_empty() {
        print(&kept.words)?;
    }
    let (session, ended) = (&kept.session, &kept.ended);
    match ended.as_str() {
        "end_turn" => Ok(()),
        "" => Err(format!(
            "{task}: how its turn ended is not known, since its holder was ended or could not write that down; say goes on with it, session {session}"
        )),
        why => Err(format!("{task}: its turn ended: {why}, session {session}")),
    }
}

pub fn stop(task: &str, now: bool) -> Result<()> {
    let place = Place::of(task)?;
    let ran = Holder::join(&place)?;
    let did = ran.is_some() || is_left_open(&place);
    let forced = now && ran.is_some();
    if let Some(mut holder) = ran {
        holder.ask(if now { &Request::End } else { &Request::Stop });
        // Until it has read the request it needs the other end of the pipe.
        until_gone(&holder.process)?;
    }
    // What an agent leaves open that does not answer, its guard ends with a new one. Nobody has to wait for that.
    let kept = if forced { place.read()? } else { settle(&place)? };
    match kept {
        Some(kept) if kept.pending_batch() => {
            crate::api::batch::cancel(&place, &kept)?;
            print(&format!("{task}: cancellation requested, use wait to collect results"))
        }
        Some(kept) if kept.open && !forced => {
            Err(format!("{task}: no agent runs any more, but its turn is still open in session {}", kept.session))
        }
        Some(kept) if did => print(&format!("{task}: ended, session {}", kept.session)),
        None if did => print(&format!("{task}: ended before it had the words")),
        Some(_) => print(&format!("{task}: no agent runs")),
        None => Err(unknown(task)),
    }
}
