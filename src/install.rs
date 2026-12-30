//! Putting the program into a folder of its own in the user's home, and taking it out again. It runs from there, whatever becomes of the folder it
//! was built in.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::commands::print;
use crate::record::home;
use crate::{Result, system};
use system::NOW;

pub(crate) fn is_same(one: &Path, other: &Path) -> bool {
    one.canonicalize().is_ok_and(|one| other.canonicalize().is_ok_and(|other| one == other))
}

pub(crate) fn files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let all = fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
    Ok(all.into_iter().filter(|file| file.file_name().to_str().is_some_and(system::ours)).map(|file| file.path()).collect())
}

pub fn install() -> Result<()> {
    let folder = home()?;
    let failed = |why: io::Error| format!("Legatus cannot be installed in {}: {why}", folder.display());
    let own = env::current_exe().map_err(failed)?;
    if is_same(&own, &folder.join(NOW)) {
        return Err("this is the installed Legatus itself; give the command to the one you have built".into());
    }
    system::put(&own, &folder).map_err(failed)?;
    print(&format!("Legatus is installed as {}", folder.join(NOW).display()))
}

pub fn uninstall() -> Result<()> {
    let folder = home()?;
    let failed = |why: io::Error| format!("Legatus cannot be taken out of {}: {why}", folder.display());
    if !folder.is_dir() || files(&folder).map_err(failed)?.is_empty() {
        return print(&format!("Legatus is not installed in {}", folder.display()));
    }
    let working = system::at_work(&folder).map_err(failed)?;
    if !working.is_empty() {
        return Err(format!("agents still work with it, so stop them first: {}", working.join(", ")));
    }
    system::wait_for_commands(&folder).map_err(failed)?;
    let own = env::current_exe().map_err(failed)?;
    let (own, others): (Vec<_>, Vec<_>) = files(&folder).map_err(failed)?.into_iter().partition(|file| is_same(file, &own));
    for file in others {
        fs::remove_file(file).map_err(failed)?;
    }
    for file in own {
        system::unlink_executable(&file).map_err(|why| format!("{}; run uninstall from a separate build", failed(why)))?;
    }
    let left = fs::read_dir(&folder).map_err(failed)?.count();
    if left == 0 {
        fs::remove_dir(&folder).map_err(failed)?;
    }
    print(&format!("Legatus is taken out of {}", folder.display()))?;
    if left > 0 {
        print("The folder stays, since something else is in it, such as what was kept of your agents.")?;
    }
    Ok(())
}
