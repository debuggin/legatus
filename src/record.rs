//! What is kept of an agent, in one folder for all: `<task>.json` says who it is and how its last turn ended, `<task>.log` holds what was
//! said to and by the agent, line by line, and `<task>.err` what the agent and its holder wrote to standard error.

use std::io::Write;
use std::path::PathBuf;
use std::time::SystemTime;
use std::{env, fs, io};

use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<crate::api::Chat>,
    /// The command that starts the agent.
    pub agent: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    pub folder: PathBuf,
    /// The agent's own name for the conversation.
    pub session: String,
    /// The options it was started with; it gets them again when it is taken up again.
    pub options: Vec<(String, String)>,
    /// The variables that were named for it at its start; it gets them again too, whoever takes it up. All others are those of whoever that is, and
    /// are not kept, since there may be keys among them.
    #[serde(default)]
    pub environment: Vec<(String, Option<String>)>,
    /// The process number of the holder.
    pub holder: u32,
    /// The agent works, or it went away before it had ended its turn and written that down.
    pub open: bool,
    /// How the last turn ended: `end_turn`, `cancelled` or another reason of ACP's, or an error in words.
    pub ended: String,
    /// The last thing the agent said in that turn.
    pub words: String,
    /// Unlike the answer for wait, these can span two turns. Older records have only words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent: Option<Recent>,
    /// What whoever waits should know beside it.
    pub notes: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Recent {
    pub older: String,
    pub latest: String,
    /// The start of this turn until its first words, then the time of its last piece of text.
    pub since: SystemTime,
}

impl Record {
    pub fn recent(&self) -> Recent {
        self.recent.clone().unwrap_or_else(|| Recent { older: String::new(), latest: self.words.clone(), since: SystemTime::UNIX_EPOCH })
    }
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
        Ok(Place { folder: Place::folder()?, task: task.to_owned() })
    }

    /// The folder of all tasks, which is made when it is not there.
    pub fn folder() -> Result<PathBuf> {
        let folder = match env::var_os("LEGATUS_HOME") {
            Some(home) => PathBuf::from(home),
            None => home()?.join("agents"),
        };
        let whole = fs::create_dir_all(&folder).and_then(|()| folder.canonicalize());
        let whole = whole.map_err(|why| format!("{}: {why}", folder.display()))?;
        // Windows writes a drive's path here as \\?\D:\..., which nobody wants to read.
        let short = whole.to_str().and_then(|path| path.strip_prefix(r"\\?\")).filter(|path| path.as_bytes()[1] == b':').map(PathBuf::from);
        Ok(short.unwrap_or(whole))
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn file(&self, ending: &str) -> PathBuf {
        self.folder.join(format!("{}.{ending}", self.task))
    }

    /// The folder is in it, so that equal tasks of two folders don't meet. The name of a pipe holds no backslash, and other signs that a path may not
    /// hold would trip programs that list the pipes.
    fn name(&self) -> String {
        format!("{}!{}", self.folder.to_string_lossy().replace([':', '?'], "").replace('\\', "!"), self.task)
    }

    /// The holder's pipe.
    pub fn pipe(&self) -> String {
        format!(r"\\.\pipe\legatus!{}", self.name())
    }

    /// The mark of all that any agent of this task ever started. No path holds the sign around it, so it is part of no other one.
    pub fn mark(&self) -> String {
        format!("|{}|", self.name())
    }

    /// The mark for the agent of this process alone.
    pub fn own_mark(&self) -> String {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        format!("{}{}-{now}|", self.mark(), std::process::id())
    }

    /// The task's record, or None when no agent ever had words on it.
    pub fn read(&self) -> Result<Option<Record>> {
        // The new one stays beside the old when that could not be replaced, and it is whole or no JSON at all.
        if let Some(new) = fs::read(self.file("json.new")).ok().and_then(|text| serde_json::from_slice(&text).ok()) {
            return Ok(Some(new));
        }
        let file = self.file("json");
        match fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map(Some).map_err(|why| format!("{}: {why}", file.display())),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(why) => Err(format!("{}: {why}", file.display())),
        }
    }

    /// Written beside it and renamed, so that nobody reads half of it, and on the disk before that, so that it is there after a power cut.
    pub fn write(&self, record: &Record) -> io::Result<()> {
        let new = self.file("json.new");
        let mut file = fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(record)?)?;
        file.sync_all()?;
        drop(file);
        // A program that reads the old one may keep Windows from replacing it. The new one counts all the same.
        let _ = fs::rename(new, self.file("json"));
        Ok(())
    }
}

/// The folder of the installed program.
pub fn home() -> Result<PathBuf> {
    env::home_dir().map(|home| home.join(".legatus")).ok_or_else(|| "this user has no home folder".into())
}
