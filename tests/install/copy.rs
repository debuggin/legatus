use std::io::Write;
use std::path::Path;

pub fn identify(program: &Path, version: &str) {
    std::fs::OpenOptions::new().append(true).open(program).unwrap().write_all(version.as_bytes()).unwrap();
}
