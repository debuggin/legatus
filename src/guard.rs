//! The guard: a small process beside each holder. When the holder is ended from outside, the guard ends what the agent started and the system left
//! running, and has the turn ended that is still open. It also does that for turns that nobody could look after, as when the power went.

use std::fs::{self, File};
use std::io::{self, BufRead, PipeWriter, Read, Write};
use std::process::ExitCode;
use std::{env, thread};

use serde::{Deserialize, Serialize};

use crate::record::Place;
use crate::{commands, system};

/// What a guard is started with, one line of JSON on its standard input. That input ends when the holder does, however it goes.
#[derive(Serialize, Deserialize)]
pub struct Watch {
    pub task: String,
    /// The mark of all that the holder's agent starts.
    pub mark: String,
    /// The holder was only started to end an open turn. Would its guard do that again, an agent that fails at it would be started for ever.
    pub closes: bool,
}

/// The holder's end of its guard's input.
pub struct Guard(PipeWriter);

impl Guard {
    pub fn start(watch: &Watch) -> io::Result<Guard> {
        let (input, mut to) = io::pipe()?;
        system::start_apart(&env::current_exe()?, "guard", [&input, &File::create(system::NULL)?, &io::stderr()])?;
        writeln!(to, "{}", serde_json::to_string(watch)?)?;
        Ok(Guard(to))
    }

    /// Nothing of the agent's runs any more.
    pub fn dismiss(mut self) {
        let _ = self.0.write_all(b"done");
    }
}

pub fn guard() -> ExitCode {
    let mut input = io::stdin().lock();
    let (mut line, mut rest) = (String::new(), String::new());
    let read = input.read_line(&mut line).map_err(|why| why.to_string());
    let watch = read.and_then(|_| serde_json::from_str::<Watch>(&line).map_err(|why| why.to_string()));
    let done = watch.and_then(|watch| {
        let place = Place::of(&watch.task)?;
        let others = (!watch.closes).then(|| thread::spawn(end_what_was_left));
        let _ = input.read_to_string(&mut rest);
        if rest != "done" {
            system::end_family(system::Job::guarded().as_ref(), &watch.mark).map_err(|why| why.to_string())?;
        }
        let Some(others) = others else { return Ok(()) };
        let own = commands::settle(&place).map(drop);
        others.join().map_err(|_| "it panicked")?;
        own
    });
    let Err(why) = done else { return ExitCode::SUCCESS };
    eprintln!("legatus: the guard could not do its work: {why}");
    ExitCode::FAILURE
}

/// Never queue behind a working holder. Re-read under the same exclusive name that a new holder takes.
pub fn reap() -> crate::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|why| why.to_string())?;
    let _enter = runtime.enter();
    for entry in fs::read_dir(Place::folder()?).map_err(|why| why.to_string())? {
        let name = entry.map_err(|why| why.to_string())?.file_name();
        let Some(task) = name.to_str().and_then(|s| s.strip_suffix(".json").or_else(|| s.strip_suffix(".json.new"))) else { continue };
        let Ok(place) = Place::of(task) else { continue };
        if !matches!(place.read(), Ok(Some(r)) if r.end_pending) {
            continue;
        }
        let _pipe = match system::Listener::bind(&place.name(), task) {
            Ok(pipe) => pipe,
            Err(why) if why.kind() == io::ErrorKind::AddrInUse => continue,
            Err(why) => return Err(why.to_string()),
        };
        if let Some(mut old) = place.read()?.filter(|old| old.end_pending) {
            system::end_family(None, &place.mark()).map_err(|why| why.to_string())?;
            place.finish(&mut old)?;
        }
    }
    Ok(())
}

/// Ends every turn that was left open in this folder, one after the other.
fn end_what_was_left() {
    let Ok(folder) = Place::folder() else { return };
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        let task = name.to_str().and_then(|name| name.strip_suffix(".json"));
        if let Some(Ok(place)) = task.map(Place::of)
            && commands::is_left_open(&place)
        {
            let _ = commands::settle(&place);
        }
    }
}
