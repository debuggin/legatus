//! The four commands, each a process of its own as in real use, with the agent in examples/test_agent.rs.

mod place;

use std::process::Stdio;

use place::{Place, agent, fails, succeeds, text, until};

#[test]
fn a_turn_ends_with_the_last_words() {
    let place = Place::new("turn");
    place.start("one", "good \"morning\" \\ ü\nsecond line");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard good \"morning\" \\ ü\nsecond line");
    assert_eq!(place.turn("one"), "over, closed");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard good \"morning\" \\ ü\nsecond line", "a second wait");
}

#[test]
fn words_reach_the_agent_while_it_works() {
    let place = Place::new("say");
    place.start("one", "work");
    place.until_the_script_runs("one");
    let waits = place.command(&["wait", "one"]).stdout(Stdio::piped()).spawn().expect("legatus runs");
    succeeds(&place.run(&["say", "one", "go", "on"]));
    assert_eq!(place.alive("one"), 2);
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&waits.wait_with_output().expect("it ends")), "heard enough");
    assert_eq!(place.alive("one"), 0, "what the agent left behind ends with it");
}

#[test]
fn advertised_steering_keeps_the_prompt_open_and_reports_failures() {
    let place = Place::new("steering");
    succeeds(&place.run(&["start", "one", "work", "--", &agent(), "steer"]));
    place.until_the_script_runs("one");
    assert!(fails(&place.run(&["say", "one", "reject"])).contains("failed"));
    assert!(fails(&place.run(&["say", "one", "error"])).contains("Invalid params"));
    succeeds(&place.run(&["say", "one", "continue"]));
    assert_eq!(place.alive("one"), 2);
    succeeds(&place.run(&["say", "one", "enough"]));
    assert!(succeeds(&place.run(&["wait", "one"])).ends_with("steered"));
    assert_eq!(place.alive("one"), 0);
}

#[test]
fn idle_steering_starts_a_prompt_once() {
    let place = Place::new("idle");
    succeeds(&place.run(&["start", "one", "work", "--", &agent(), "steer"]));
    place.until_the_script_runs("one");
    succeeds(&place.run(&["say", "one", "idle"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard idle");
    assert_eq!(place.turn("one"), "over, closed");
    let log = std::fs::read_to_string(place.file("one", "log")).unwrap();
    assert_eq!(log.matches("_session/steering").count(), 1);
    assert_eq!(log.matches("session/prompt").count(), 2);
}

#[test]
fn the_selected_client_name_stays_with_its_agent() {
    let place = Place::new("client");
    let config = place.file("config", "toml");
    std::fs::write(&config, "[agents.worker]\nclient_name = 'My launcher'").unwrap();
    succeeds(&place.run(&["start", "one", "--profile", "worker", "hi", "--", &agent()]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard hi");
    std::fs::remove_file(config).unwrap();
    succeeds(&place.run(&["say", "one", "again"]));
    succeeds(&place.run(&["wait", "one"]));
    let log = std::fs::read_to_string(place.file("one", "log")).unwrap();
    assert_eq!(log.matches(r#""name":"My launcher""#).count(), 2);
    place.start("other", "hi");
    succeeds(&place.run(&["wait", "other"]));
    assert!(std::fs::read_to_string(place.file("other", "log")).unwrap().contains(r#""name":"legatus""#));
}

#[test]
fn separate_records_can_use_the_installed_profile() {
    let place = Place::new("profiles");
    let home = place.folder.join(".legatus");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("config.toml"), "[agents.builder]\nclient_name = 'Build runner'").unwrap();
    let start = |task: &str, profile: &str| {
        let mut command = place.command(&["start", task, "--profile", profile, "hi", "--", &agent()]);
        command.env("USERPROFILE", &place.folder).env_remove("LEGATUS_BUILDER_CLIENT_NAME");
        command
    };
    assert!(fails(&start("one", "missing").output().unwrap()).contains("unknown agent profile"));
    succeeds(&start("one", "builder").output().unwrap());
    succeeds(&start("two", "builder").env("LEGATUS_BUILDER_CLIENT_NAME", "Other runner").output().unwrap());
    for (task, name) in [("one", "Build runner"), ("two", "Other runner")] {
        succeeds(&place.run(&["wait", task]));
        assert_eq!(place.record(task)["client_name"], name);
    }
}

#[test]
fn a_stop_ends_turn_script_and_child_and_the_conversation_goes_on() {
    let place = Place::new("stop");
    place.start("one", "work");
    place.until_the_script_runs("one");
    let waits = place.command(&["wait", "one"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().expect("legatus runs");
    succeeds(&place.run(&["stop", "one"]));
    assert_eq!(place.alive("one"), 0);
    assert_eq!(place.turn("one"), "over, closed");
    assert!(fails(&waits.wait_with_output().expect("it ends")).contains("cancelled"));
    let session = place.session("one");
    succeeds(&place.run(&["say", "one", "recall"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "work, recall");
    assert_eq!(place.session("one"), session);
}

#[test]
fn agents_side_by_side_do_not_meet() {
    let (here, there) = (Place::new("here"), Place::new("there"));
    for (place, task) in [(&here, "one"), (&here, "two"), (&there, "one")] {
        place.start(task, "work");
        place.until_the_script_runs(task);
    }
    succeeds(&here.run(&["stop", "one"]));
    assert_eq!((here.alive("one"), here.alive("two"), there.alive("one")), (0, 2, 2));
    succeeds(&there.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&there.run(&["wait", "one"])), "heard enough");
    assert_eq!(here.alive("two"), 2);
    succeeds(&here.run(&["stop", "two"]));
}

/// An agent that another one starts belongs to that one, and never the other way round.
#[test]
fn a_stop_ends_only_what_belongs_to_that_agent() {
    let place = Place::new("nested");
    // The names begin alike on purpose.
    for (task, words) in [("one", "nest"), ("one-2", "work"), ("on", "leave")] {
        place.start(task, words);
        place.until_the_script_runs(task);
    }
    let own = place.command(&["wait", "one-2"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let mut own = own.expect("a program of the user's own");
    place.until_the_script_runs("inner");
    succeeds(&place.run(&["stop", "inner"]));
    assert_eq!(["one", "one-2", "on", "inner"].map(|task| place.alive(task)), [2, 2, 2, 0]);

    succeeds(&place.run(&["say", "one", "nest"]));
    until("the inner agent works again", || place.file("inner", "json").exists() && place.alive("inner") == 2);
    succeeds(&place.run(&["stop", "one"]));
    assert_eq!(["one", "one-2", "on", "inner"].map(|task| place.alive(task)), [0, 2, 2, 0]);
    assert!(own.try_wait().expect("a look").is_none(), "a program that no agent started was ended");
    for task in ["on", "one-2"] {
        succeeds(&place.run(&["stop", task]));
    }
    own.wait().expect("it ends");
}

#[test]
fn options_are_set_and_stay_set() {
    let place = Place::new("options");
    succeeds(&place.run(&["start", "one", "--set", "model=large", "--set", "fast=true", "options", "--", &agent()]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "large true");
    succeeds(&place.run(&["say", "one", "options"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "large true", "in a new process of the agent");

    succeeds(&place.run(&["start", "shown", "--set", "model=large one", "options", "--", &agent()]));
    assert_eq!(succeeds(&place.run(&["wait", "shown"])), "large false", "by the name that is shown");

    let start = |options: [&str; 4]| fails(&place.run(&[&["start", "two"], &options[..], &["options", "--", &agent()]].concat()));
    let why = start(["--set", "model=huge", "--set", "fast=true"]);
    assert!(why.contains("did not take the option model=huge") && why.contains("model (small, large), fast (true, false)"), "{why}");
    assert!(start(["--set", "fast=true", "--set", "model=large"]).contains("fast was set to true and is false"));
}

/// The agent is named by a path from its folder, and spoken to from another one.
#[test]
fn an_agent_goes_on_where_and_with_what_it_began() {
    let (place, elsewhere) = (Place::new("began"), Place::new("elsewhere"));
    std::fs::copy(agent(), place.folder.join("copy.exe")).expect("a copy");
    let start = ["start", "one", "--env", "TEST_WORD=named", "environment", "--", r".\copy.exe"];
    succeeds(&place.command(&start).env("TEST_WORD", "first").env("TEST_KEY", "secret one").output().expect("it runs"));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "named, secret one");
    let mut say = place.command(&["say", "one", "environment"]);
    say.current_dir(&elsewhere.folder).env("TEST_WORD", "second").env("TEST_KEY", "secret two");
    succeeds(&say.output().expect("it runs"));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "named, secret two");
    // It said them itself, so they stand in the log and as its last words. Nothing else of what it was not told to keep does.
    let unnamed = place.command(&["start", "two", "hello", "--", &agent()]).env("TEST_KEY", "secret three").output().expect("it runs");
    succeeds(&unnamed);
    succeeds(&place.run(&["wait", "two"]));
    for file in std::fs::read_dir(place.folder.join("home")).expect("a folder") {
        let kept = std::fs::read(file.expect("a file").path()).expect("a file");
        assert!(!text(&kept).contains("secret three") && !text(&kept).contains("TEST_KEY"), "a key is on the disk");
    }
}

/// Agents that come from npm are scripts in the path.
#[test]
fn an_agent_is_found_as_a_shell_finds_it() {
    let place = Place::new("found");
    std::fs::write(place.folder.join("found-agent.cmd"), format!("@\"{}\" %*\r\n", agent())).expect("a script");
    let path = format!("PATH={};{}", place.folder.display(), std::env::var("PATH").expect("a path"));
    for name in ["found-agent", "found-agent.cmd"] {
        succeeds(&place.run(&["start", "one", "--env", &path, "hello", "--", name]));
        assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard hello");
    }
}

#[test]
fn what_an_agent_tells_again_is_not_its_answer() {
    let place = Place::new("loads");
    succeeds(&place.run(&["start", "one", "hello", "--", &agent(), "loads"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "heard hello");
    for (words, answer) in [("again", "heard again"), ("quiet", "")] {
        succeeds(&place.run(&["say", "one", words]));
        assert_eq!(succeeds(&place.run(&["wait", "one"])), answer);
    }
}

#[test]
fn a_question_for_permission_is_answered_with_no() {
    let place = Place::new("ask");
    place.start("one", "ask");
    let waited = place.run(&["wait", "one"]);
    assert_eq!(succeeds(&waited), "it said no");
    assert!(text(&waited.stderr).contains("format the disk"));
}

#[test]
fn what_cannot_be_done_is_said() {
    let place = Place::new("cannot");
    for command in [&["say", "one", "hello"][..], &["wait", "one"], &["stop", "one"]] {
        assert!(fails(&place.run(command)).contains("no agent has worked on it"));
    }
    assert!(fails(&place.run(&["start", "../one", "hello", "--", &agent()])).contains("no name for a task"));
    let why = fails(&place.run(&["start", "one", "hello", "--", "no-such-agent"]));
    assert!(why.contains("no-such-agent"), "{why}");
    assert!(fails(&place.run(&["start", "one", "--session", "gone", "hello", "--", &agent()])).contains("gone"));
    assert_eq!(place.run(&["start", "one", "hello"]).status.code(), Some(2));

    place.start("one", "fail");
    assert!(fails(&place.run(&["wait", "one"])).contains("as it was told"));

    place.start("one", "work");
    assert!(fails(&place.run(&["start", "one", "hello", "--", &agent()])).contains("runs already"));
    succeeds(&place.run(&["stop", "one"]));

    succeeds(&place.run(&["start", "two", "hello", "--", &agent(), "bare"]));
    succeeds(&place.run(&["wait", "two"]));
    assert!(fails(&place.run(&["say", "two", "hello"])).contains("take up a conversation again"));
}
