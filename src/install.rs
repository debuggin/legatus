//! Putting the program into a folder of its own in the user's home, and taking it out again. It runs from there, whatever becomes of the folder it
//! was built in.

use std::env;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::commands::print;
use crate::record::home;
use crate::{Result, system_windows as system};

/// The program, and the one before it as the way back. The others are there for a moment, or while agents still run in them.
const NOW: &str = "legatus.exe";
const BEFORE: &str = "legatus-before.exe";
const NEW: &str = "legatus-new.exe";
const OLD: &str = "legatus-old-";

fn is_same(one: &Path, other: &Path) -> bool {
    one.canonicalize().is_ok_and(|one| other.canonicalize().is_ok_and(|other| one == other))
}

fn files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let ours = |name: &str| [NOW, BEFORE, NEW].contains(&name) || name.starts_with(OLD);
    let all = fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
    Ok(all.into_iter().filter(|file| file.file_name().to_str().is_some_and(ours)).map(|file| file.path()).collect())
}

pub fn install() -> Result<()> {
    let folder = home()?;
    let failed = |why: io::Error| format!("Legatus cannot be installed in {}: {why}", folder.display());
    let own = env::current_exe().map_err(failed)?;
    if is_same(&own, &folder.join(NOW)) {
        return Err("this is the installed Legatus itself; give the command to the one you have built".into());
    }
    put(&own, &folder).map_err(failed)?;
    print(&format!("Legatus is installed as {}", folder.join(NOW).display()))
}

/// The program is never written over, only renamed, which also works while agents run in it.
fn put(own: &Path, folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let [now, before, new] = [NOW, BEFORE, NEW].map(|name| folder.join(name));
    // The same one again would take the place of the way back.
    if now.exists() && fs::read(own)? == fs::read(&now)? {
        return Ok(());
    }
    if is_same(own, &before) {
        fs::rename(&before, &new)?;
    } else {
        fs::copy(own, &new)?;
    }
    if now.exists() {
        make_room(folder, &before)?;
        fs::rename(&now, &before)?;
    }
    fs::rename(&new, &now).inspect_err(|_| {
        // Without this there would be no Legatus at all until somebody installs one again.
        let _ = fs::rename(&before, &now);
    })
}

/// Windows doesn't delete a program that runs. It gets another name then, and goes when the next one is installed.
fn make_room(folder: &Path, before: &Path) -> io::Result<()> {
    for file in files(folder)? {
        if file.file_name().is_some_and(|name| name.to_string_lossy().starts_with(OLD)) {
            let _ = fs::remove_file(file);
        }
    }
    match fs::remove_file(before) {
        Err(why) if why.kind() == io::ErrorKind::PermissionDenied => {
            let mut free = (1..).map(|number| folder.join(format!("{OLD}{number}.exe"))).filter(|file| !file.exists());
            fs::rename(before, free.next().expect("numbers don't run out"))
        }
        Err(why) if why.kind() != io::ErrorKind::NotFound => Err(why),
        _ => Ok(()),
    }
}

pub fn uninstall() -> Result<()> {
    let folder = home()?;
    let failed = |why: io::Error| format!("Legatus cannot be taken out of {}: {why}", folder.display());
    if !folder.is_dir() || files(&folder).map_err(failed)?.is_empty() {
        return print(&format!("Legatus is not installed in {}", folder.display()));
    }
    let working = at_work(&folder).map_err(failed)?;
    if !working.is_empty() {
        return Err(format!("agents still work with it, so stop them first: {}", working.join(", ")));
    }
    // What still runs is a command or a guard that is about to end.
    loop {
        let running = system::running_from(&folder).map_err(failed)?;
        for process in &running {
            system::wait_until_gone(process).map_err(failed)?;
        }
        if running.is_empty() {
            break;
        }
    }
    let own = env::current_exe().map_err(failed)?;
    let (own, others): (Vec<_>, Vec<_>) = files(&folder).map_err(failed)?.into_iter().partition(|file| is_same(file, &own));
    for file in others {
        fs::remove_file(file).map_err(failed)?;
    }
    let left = fs::read_dir(&folder).map_err(failed)?.count() - own.len();
    match own.first() {
        Some(own) => delete_after_us(own, &folder).map_err(failed)?,
        None if left == 0 => fs::remove_dir(&folder).map_err(failed)?,
        None => {}
    }
    print(&format!("Legatus is taken out of {}", folder.display()))?;
    if left > 0 {
        print("The folder stays, since something else is in it, such as what was kept of your agents.")?;
    }
    Ok(())
}

/// The tasks whose agents the installed program holds, by the pipes that it serves.
fn at_work(folder: &Path) -> io::Result<Vec<String>> {
    let mut tasks = Vec::new();
    for pipe in fs::read_dir(r"\\.\pipe\")?.flatten() {
        if let Some(name) = pipe.file_name().to_str().filter(|name| name.starts_with("legatus!"))
            && let Some((_, holder)) = system::join_pipe(&format!(r"\\.\pipe\{name}"))?
            && system::runs_from(&holder, folder)
        {
            tasks.extend(name.rsplit('!').next().map(str::to_owned));
        }
    }
    Ok(tasks)
}

/// A program can't delete its own file on Windows, so another one waits for its end.
fn delete_after_us(file: &Path, folder: &Path) -> io::Result<()> {
    let script = "Wait-Process -Id $env:LEGATUS_ENDS -ErrorAction SilentlyContinue
        [IO.File]::Delete($env:LEGATUS_FILE)
        [IO.Directory]::Delete($env:LEGATUS_FOLDER)";
    let mut after = Command::new("powershell");
    after.args(["-NoProfile", "-NonInteractive", "-Command", script]).current_dir(env::temp_dir()).creation_flags(CREATE_NO_WINDOW);
    after.env("LEGATUS_ENDS", std::process::id().to_string()).env("LEGATUS_FILE", file).env("LEGATUS_FOLDER", folder);
    after.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop)
}
