//! Installing, a newer version over one in which agents work, going back, and taking it out, all in a home of its own.

mod place;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use place::{Place, agent, fails, succeeds, until};

struct Trial {
    place: Place,
}

impl Trial {
    fn new(name: &str) -> Trial {
        Trial { place: Place::new(name) }
    }

    fn installed(&self, name: &str) -> PathBuf {
        self.place.folder.join(".legatus").join(name)
    }

    fn names(&self) -> Vec<String> {
        let all = fs::read_dir(self.place.folder.join(".legatus")).expect("the folder");
        let mut names: Vec<_> = all.map(|file| file.expect("a file").file_name().into_string().expect("a name")).collect();
        names.sort();
        names
    }

    /// The program as it is built. More bytes at its end make it another version that runs.
    fn build(&self, version: &str) -> PathBuf {
        let program = self.place.folder.join(format!("built-{version}.exe"));
        fs::write(&program, [&fs::read(env!("CARGO_BIN_EXE_legatus")).expect("the program"), version.as_bytes()].concat()).expect("a copy");
        program
    }

    /// Without LEGATUS_HOME, so that everything is in the home folder.
    fn run(&self, program: &Path, arguments: &[&str]) -> Output {
        let mut command = Command::new(program);
        command.args(arguments).current_dir(&self.place.folder).env_remove("LEGATUS_HOME").env("USERPROFILE", &self.place.folder);
        command.output().expect("legatus runs")
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        for task in ["one", "two", "three"] {
            self.run(Path::new(env!("CARGO_BIN_EXE_legatus")), &["stop", task, "--now"]);
        }
    }
}

#[test]
fn a_newer_version_serves_the_agents_of_the_one_before() {
    let trial = Trial::new("install");
    let (first, second, third) = (trial.build("1"), trial.build("22"), trial.build("333"));
    let length =
        |name: &str| fs::metadata(trial.installed(name)).map_or(0, |file| file.len()) - fs::metadata(&first).expect("a file").len();
    assert!(succeeds(&trial.run(&first, &["install"])).contains("legatus.exe"));
    let legatus = trial.installed("legatus.exe");
    for task in ["one", "two"] {
        succeeds(&trial.run(&legatus, &["start", task, "work", "--", &agent()]));
    }

    for version in [&second, &third] {
        succeeds(&trial.run(version, &["install"]));
        // The same one again is no newer one, and leaves the way back.
        succeeds(&trial.run(version, &["install"]));
    }
    // The first is still there, since agents work in it.
    assert_eq!(trial.names(), ["agents", "legatus-before.exe", "legatus-old-1.exe", "legatus.exe"]);
    assert_eq!((length("legatus.exe"), length("legatus-before.exe")), (2, 1));
    assert!(fails(&trial.run(&legatus, &["start", "one", "work", "--", &agent()])).contains("runs already"));
    succeeds(&trial.run(&legatus, &["say", "one", "enough"]));
    assert_eq!(succeeds(&trial.run(&legatus, &["wait", "one"])), "heard enough");
    succeeds(&trial.run(&legatus, &["stop", "two"]));
    succeeds(&trial.run(&legatus, &["say", "two", "recall"]));
    assert_eq!(succeeds(&trial.run(&legatus, &["wait", "two"])), "work, recall");

    succeeds(&trial.run(&trial.installed("legatus-before.exe"), &["install"]));
    assert_eq!((length("legatus.exe"), length("legatus-before.exe")), (1, 2), "the way back");
    until("the first version is not needed any more", || {
        succeeds(&trial.run(&first, &["install"]));
        succeeds(&trial.run(&second, &["install"]));
        trial.names() == ["agents", "legatus-before.exe", "legatus.exe"]
    });
    assert!(fails(&trial.run(&legatus, &["install"])).contains("the installed Legatus itself"));
}

#[test]
fn taking_it_out_leaves_agents_at_work_and_what_was_kept_of_them() {
    let trial = Trial::new("uninstall");
    let build = trial.build("1");
    assert!(succeeds(&trial.run(&build, &["uninstall"])).contains("is not installed"));
    succeeds(&trial.run(&build, &["install"]));
    let legatus = trial.installed("legatus.exe");
    succeeds(&trial.run(&legatus, &["uninstall"]));
    assert!(!trial.installed("").exists());

    succeeds(&trial.run(&build, &["install"]));
    fs::write(trial.installed("config.toml"), "private_words = []").unwrap();
    succeeds(&trial.run(&legatus, &["uninstall"]));
    assert_eq!(trial.names(), ["config.toml"]);
    fs::remove_file(trial.installed("config.toml")).unwrap();

    succeeds(&trial.run(&build, &["install"]));
    succeeds(&trial.run(&legatus, &["start", "one", "work", "--", &agent()]));
    let why = fails(&trial.run(&build, &["uninstall"]));
    assert!(why.contains("stop them first: one"), "{why}");
    succeeds(&trial.run(&legatus, &["stop", "one"]));
    assert!(succeeds(&trial.run(&build, &["uninstall"])).contains("The folder stays"));
    assert_eq!(trial.names(), ["agents"]);
    assert!(trial.installed("agents").join("one.json").exists());
}

/// Whoever builds it may give it to others.
#[test]
fn the_program_does_not_hold_the_builders_home() {
    let home = std::env::home_dir().expect("a home").to_str().expect("a path").to_lowercase();
    let program: Vec<u8> = fs::read(env!("CARGO_BIN_EXE_legatus")).expect("the program").to_ascii_lowercase();
    for written in [home.clone(), home.replace('\\', "/"), home.replace('\\', r"\\")] {
        let wide: Vec<u8> = written.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for bytes in [written.as_bytes(), &wide] {
            assert!(!program.windows(bytes.len()).any(|part| part == bytes), "a path of the builder is in the program");
        }
    }
}
