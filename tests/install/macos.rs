use std::path::Path;
use std::process::Command;

/// Give each copy its own ad hoc signature. Appending arbitrary data would
/// invalidate the executable signature required on Apple silicon.
pub fn identify(program: &Path, version: &str) {
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--identifier", &format!("legatus.test.{version}")])
            .arg(program)
            .status()
            .unwrap()
            .success()
    );
}
