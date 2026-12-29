//! legatus starts an agent that speaks ACP, the Agent Client Protocol, says words to it while it works, waits for its end and stops it.

mod holder;
mod record;
mod system_windows;

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::OwnedHandle;
use std::process::ExitCode;

use holder::{Order, Report, Request};
use record::Place;
use system_windows as system;

type Result<T> = std::result::Result<T, String>;

const HELP: &str = "\
legatus start TASK [--session ID] [--set OPTION=VALUE]... WORDS -- AGENT [ARGUMENTS]
    starts the agent in this folder and gives it its first words, with --session in a conversation it had before, and with --set after
    setting an option that it offers over ACP, such as model
legatus say TASK WORDS
    says something to it, also while it works; one that has ended is taken up again in its conversation
legatus wait TASK
    ends when the agent has ended its turn, with its last words
legatus stop TASK [--now]
    cancels the turn, then ends all that the agent started; with --now without asking the agent
legatus help

LEGATUS_HOME names the folder where all of them find an agent again.";

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let done = match arguments[..] {
        ["hold"] => return holder::hold(),
        ["help"] => {
            println!("{HELP}");
            Ok(())
        }
        ["start", task, ref rest @ ..] => {
            let (mut rest, mut session, mut options) = (rest, None, Vec::new());
            loop {
                rest = match rest {
                    ["--session", id, more @ ..] => {
                        session = Some(*id);
                        more
                    }
                    ["--set", option, more @ ..] => {
                        let Some((id, value)) = option.split_once('=') else { return misused() };
                        options.push((id.to_owned(), value.to_owned()));
                        more
                    }
                    _ => break,
                }
            }
            match rest.iter().position(|word| *word == "--").map(|at| (&rest[..at], &rest[at + 1..])) {
                Some((words @ [_, ..], agent @ [_, ..])) => start(task, session, options, &words.join(" "), agent),
                _ => return misused(),
            }
        }
        ["say", task, ref words @ ..] if !words.is_empty() => say(task, &words.join(" ")),
        ["wait", task] => wait(task),
        ["stop", task] => stop(task, Request::Stop),
        ["stop", task, "--now"] => stop(task, Request::End),
        _ => return misused(),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn misused() -> ExitCode {
    eprintln!("{HELP}");
    ExitCode::from(2)
}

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
    fn say(&mut self, words: &str) -> bool {
        self.ask(&Request::Say(words.to_owned())) && matches!(BufReader::new(&self.pipe).read_line(&mut String::new()), Ok(1..))
    }
}

fn until_gone(process: &OwnedHandle) -> Result<()> {
    system::wait_until_gone(process).map_err(|why| format!("the holder cannot be waited for: {why}"))
}

/// Starts a holder. Back with the conversation and the holder's process when the agent has the words.
fn launch(place: &Place, order: &Order) -> Result<(String, OwnedHandle)> {
    let told = |why: std::io::Error| format!("{}: the holder could not be started: {why}", order.task);
    let program = env::current_exe().map_err(told)?;
    let errors = OpenOptions::new().create(true).append(true).open(place.file("err")).map_err(told)?;
    let (input, mut to) = std::io::pipe().map_err(told)?;
    let (from, output) = std::io::pipe().map_err(told)?;
    let started = system::start_apart(&program, "hold", [&input, &output, &errors]).map_err(told)?;
    drop((input, output));
    let order_line = serde_json::to_string(order).expect("an order is JSON") + "\n";
    to.write_all(order_line.as_bytes()).map_err(told)?;
    let mut report = String::new();
    BufReader::new(from).read_line(&mut report).map_err(told)?;
    let report: Report = serde_json::from_str(&report)
        .map_err(|_| format!("{}: the holder ended without a word, see {}", order.task, place.file("err").display()))?;
    let session = report.map_err(|why| format!("{}: {why}", order.task))?;
    if started.bound && order.words.is_some() {
        eprintln!("{}: it ends with whoever started it, whose Windows job lets nothing go", order.task);
    }
    Ok((session, started.process))
}

fn start(task: &str, session: Option<&str>, options: Vec<(String, String)>, words: &str, agent: &[&str]) -> Result<()> {
    let place = Place::of(task)?;
    if Holder::join(&place)?.is_some() {
        return Err(format!("{task}: its agent runs already; say gives it words"));
    }
    if let Some(old) = place.read()?.filter(|old| old.open && Some(old.session.as_str()) != session) {
        eprintln!("{task}: the turn of the conversation it had before, {}, was never ended", old.session);
    }
    if session.is_none() {
        for file in ["log", "err"].map(|ending| place.file(ending)) {
            File::create(&file).map_err(|why| format!("{}: {why}", file.display()))?;
        }
    }
    let order = Order {
        task: task.into(),
        agent: agent.iter().map(|part| (*part).to_owned()).collect(),
        folder: env::current_dir().map_err(|why| why.to_string())?,
        session: session.map(Into::into),
        options,
        words: Some(words.into()),
    };
    let (session, _) = launch(&place, &order)?;
    println!("{task}: it works, session {session}");
    Ok(())
}

/// Takes up the conversation again, with the words or, without any, to end its open turn.
fn again(place: &Place, task: &str, words: Option<&str>) -> Result<(String, OwnedHandle)> {
    let kept = known(place, task)?;
    let order = Order {
        task: task.into(),
        agent: kept.agent,
        folder: kept.folder,
        session: Some(kept.session),
        options: kept.options,
        words: words.map(Into::into),
    };
    launch(place, &order)
}

fn known(place: &Place, task: &str) -> Result<record::Record> {
    place.read()?.ok_or_else(|| format!("{task}: no agent was started on it"))
}

fn say(task: &str, words: &str) -> Result<()> {
    let place = Place::of(task)?;
    if let Some(mut holder) = Holder::join(&place)? {
        if holder.say(words) {
            println!("{task}: it has the words");
            return Ok(());
        }
        until_gone(&holder.process)?;
    }
    let (session, _) = again(&place, task, Some(words))?;
    println!("{task}: it had ended and works again, session {session}");
    Ok(())
}

fn wait(task: &str) -> Result<()> {
    let place = Place::of(task)?;
    if let Some(holder) = Holder::join(&place)? {
        until_gone(&holder.process)?;
    }
    let kept = known(&place, task)?;
    for note in &kept.notes {
        eprintln!("{task}: {note}");
    }
    if !kept.words.is_empty() {
        println!("{}", kept.words);
    }
    match kept.ended.as_str() {
        "end_turn" => Ok(()),
        "" => Err(format!(
            "{task}: it was ended in the middle of its turn, which is still open in session {}; say goes on with it, stop ends it",
            kept.session
        )),
        why => Err(format!("{task}: its turn ended with {why}, session {}", kept.session)),
    }
}

fn stop(task: &str, how: Request) -> Result<()> {
    let place = Place::of(task)?;
    if let Some(mut holder) = Holder::join(&place)? {
        holder.ask(&how);
        until_gone(&holder.process)?;
    } else if !known(&place, task)?.open {
        println!("{task}: no agent runs");
        return Ok(());
    } else if matches!(how, Request::Stop) {
        until_gone(&again(&place, task, None)?.1)?;
    }
    let kept = known(&place, task)?;
    if kept.open {
        return Err(format!(
            "{task}: no agent runs any more, but its turn is still open in session {}; stop without --now ends it",
            kept.session
        ));
    }
    println!("{task}: ended, session {}", kept.session);
    Ok(())
}
