//! What is kept of an agent, in one folder for all: `<task>.json` says who it is and how its last turn ended, `<task>.log` holds what was
//! said in ACP, line by line, and `<task>.err` what the agent and its holder wrote to standard error.

use std::path::PathBuf;
use std::{env, fs, io};

use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Serialize, Deserialize)]
pub struct Record {
    /// The command that starts the agent.
    pub agent: Vec<String>,
    pub folder: PathBuf,
    /// The agent's own name for the conversation.
    pub session: String,
    /// The options it was started with; it gets them again when it is taken up again.
    pub options: Vec<(String, String)>,
    /// The process number of the holder.
    pub holder: u32,
    /// The agent has not said that its turn is over: it works, or it went away in the middle.
    pub open: bool,
    /// How the last turn ended: `end_turn`, `cancelled` or another reason of ACP's, or an error in words.
    pub ended: String,
    /// The last thing the agent said in that turn.
    pub words: String,
    /// What whoever waits should know beside it.
    pub notes: Vec<String>,
}

/// The place of one task's files.
pub struct Place {
    folder: PathBuf,
    task: String,
}

impl Place {
    pub fn of(task: &str) -> Result<Place> {
        let plain = |sign: char| sign.is_ascii_alphanumeric() || "._-".contains(sign);
        if !task.starts_with(|first: char| first.is_ascii_alphanumeric()) || !task.chars().all(plain) {
            return Err(format!("{task:?} is no name for a task: letters, digits, '.', '_' and '-' are"));
        }
        let folder = match env::var_os("LEGATUS_HOME") {
            Some(home) => PathBuf::from(home),
            None => PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("neither LEGATUS_HOME nor LOCALAPPDATA is set")?).join("legatus"),
        };
        let whole = fs::create_dir_all(&folder).and_then(|()| folder.canonicalize());
        let whole = whole.map_err(|why| format!("{}: {why}", folder.display()))?;
        // Windows writes a drive's path here as \\?\D:\..., which nobody wants to read.
        let short = whole.to_str().and_then(|path| path.strip_prefix(r"\\?\")).filter(|path| path.as_bytes()[1] == b':').map(PathBuf::from);
        Ok(Place { folder: short.unwrap_or(whole), task: task.to_owned() })
    }

    pub fn file(&self, ending: &str) -> PathBuf {
        self.folder.join(format!("{}.{ending}", self.task))
    }

    /// The holder's pipe. The folder is in its name, so that equal tasks of two folders don't meet. A pipe's name holds no backslash, and other
    /// signs that a path may not hold would trip programs that list the pipes.
    pub fn pipe(&self) -> String {
        let folder = self.folder.to_string_lossy().replace([':', '?'], "").replace('\\', "!");
        format!(r"\\.\pipe\legatus!{folder}!{}", self.task)
    }

    /// The task's record, or None when no agent was ever started on it.
    pub fn read(&self) -> Result<Option<Record>> {
        let file = self.file("json");
        match fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map(Some).map_err(|why| format!("{}: {why}", file.display())),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(why) => Err(format!("{}: {why}", file.display())),
        }
    }

    /// Written beside it and renamed, so that nobody reads half of it.
    pub fn write(&self, record: &Record) -> io::Result<()> {
        let new = self.file("json.new");
        fs::write(&new, serde_json::to_vec_pretty(record)?)?;
        fs::rename(new, self.file("json"))
    }
}
