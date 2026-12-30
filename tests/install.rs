//! Installing, a newer version over one in which agents work, going back, and taking it out, all in a home of its own.

mod place;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use place::{Place, agent, exe, fails, succeeds, until};
#[cfg_attr(windows, path = "install/windows.rs")]
#[cfg_attr(unix, path = "install/unix.rs")]
mod system;
#[cfg_attr(target_os = "macos", path = "install/macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "install/copy.rs")]
mod version;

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

    /// A distinct executable for each version.
    fn build(&self, version: &str) -> PathBuf {
        let program = self.place.folder.join(exe(&format!("built-{version}")));
        fs::copy(env!("CARGO_BIN_EXE_legatus"), &program).unwrap();
        version::identify(&program, version);
        program
    }

    /// Without LEGATUS_HOME, so that everything is in the home folder.
    fn run(&self, program: &Path, arguments: &[&str]) -> Output {
        let mut command = Command::new(program);
        command
            .args(arguments)
            .current_dir(&self.place.folder)
            .env_remove("LEGATUS_HOME")
            .env("USERPROFILE", &self.place.folder)
            .env("HOME", &self.place.folder);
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
    let check = |name: &str, expected: &Path| {
        assert!(fs::read(trial.installed(&exe(name))).unwrap() == fs::read(expected).unwrap(), "wrong version of {name}");
    };
    assert!(succeeds(&trial.run(&first, &["install"])).contains(&exe("legatus")));
    let legatus = trial.installed(&exe("legatus"));
    for task in ["one", "two", "three"] {
        succeeds(&trial.run(&legatus, &["start", task, "work", "--", &agent()]));
    }

    for version in [&second, &third] {
        succeeds(&trial.run(version, &["install"]));
        // The same one again is no newer one, and leaves the way back.
        succeeds(&trial.run(version, &["install"]));
    }
    assert_eq!(trial.names(), system::during_update());
    check("legatus", &third);
    check("legatus-before", &second);
    // The guard of the first version must still be able to launch a holder
    // to close the interrupted turn, without a command doing it for it.
    succeeds(&trial.run(&legatus, &["stop", "three", "--now"]));
    until("the original guard settles the turn", || {
        let errors = fs::read_to_string(trial.installed("agents/three.err")).unwrap();
        assert!(!errors.contains("could not be ended"), "{errors}");
        let record: serde_json::Value = serde_json::from_slice(&fs::read(trial.installed("agents/three.json")).unwrap()).unwrap();
        record["open"] == false
    });
    assert!(fails(&trial.run(&legatus, &["start", "one", "work", "--", &agent()])).contains("runs already"));
    succeeds(&trial.run(&legatus, &["say", "one", "enough"]));
    assert_eq!(succeeds(&trial.run(&legatus, &["wait", "one"])), "heard enough");
    succeeds(&trial.run(&legatus, &["stop", "two"]));
    succeeds(&trial.run(&legatus, &["say", "two", "recall"]));
    assert_eq!(succeeds(&trial.run(&legatus, &["wait", "two"])), "work, recall");

    succeeds(&trial.run(&trial.installed(&exe("legatus-before")), &["install"]));
    check("legatus", &second);
    check("legatus-before", &third);
    until("the first version is not needed any more", || {
        succeeds(&trial.run(&first, &["install"]));
        succeeds(&trial.run(&second, &["install"]));
        trial.names() == system::after_update()
    });
    assert!(fails(&trial.run(&legatus, &["install"])).contains("the installed Legatus itself"));
}

#[test]
fn taking_it_out_leaves_agents_at_work_and_what_was_kept_of_them() {
    let trial = Trial::new("uninstall");
    let build = trial.build("1");
    assert!(succeeds(&trial.run(&build, &["uninstall"])).contains("is not installed"));
    succeeds(&trial.run(&build, &["install"]));
    let legatus = trial.installed(&exe("legatus"));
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
