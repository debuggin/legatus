//! Native Claude Code stream tests, entirely local.
mod place;

use std::path::Path;

use place::{Place, fails, succeeds};

fn start(task: &str, words: &str) -> Place {
    let place = Place::new(task);
    let example = Path::new(env!("CARGO_BIN_EXE_legatus")).with_file_name(place::exe("examples/test_claude"));
    std::fs::copy(example, place.folder.join(place::exe("Claude"))).unwrap();
    let args = ["start", "test", "--model", "small", "--effort", "high", "--env", "TEST_EXCLUDED", words, "--", &place::exe("./Claude")];
    let output = place.command(&args).env("TEST_EXCLUDED", "key").output().unwrap();
    assert!(succeeds(&output).contains("session one"));
    place
}

#[test]
fn a_prompt_result_does_not_end_background_work() {
    let place = start("claude-work", "work");
    assert!(succeeds(&place.run(&["say", "test", "finish"])).contains("it has the words"));
    assert_eq!(succeeds(&place.run(&["wait", "test"])), "finished");
    assert!(succeeds(&place.run(&["read", "test"])).starts_with("running\nfinished\ntest: ended, "));
}

#[test]
fn interrupt_and_resume_ignore_the_interrupted_tasks_result() {
    let place = start("claude-stop", "work");
    succeeds(&place.run(&["stop", "test"]));
    assert!(fails(&place.run(&["wait", "test"])).contains("cancelled"));
    let again = place.command(&["say", "test", "again"]).env("TEST_EXCLUDED", "other").output().unwrap();
    assert!(succeeds(&again).contains("session one"));
    assert_eq!(succeeds(&place.run(&["wait", "test"])), "remembered");
}

#[test]
fn a_result_before_the_followup_replay_belongs_to_the_first_prompt() {
    let place = start("claude-crossed", "first");
    succeeds(&place.run(&["say", "test", "second"]));
    assert_eq!(succeeds(&place.run(&["wait", "test"])), "second");
    assert!(succeeds(&place.run(&["read", "test"])).starts_with("first\nsecond\ntest: ended, "));
}

#[test]
fn a_forced_stop_settles_without_another_claude_prompt() {
    let place = start("claude-now", "work");
    succeeds(&place.run(&["stop", "test", "--now"]));
    assert!(fails(&place.run(&["wait", "test"])).contains("stopped with --now"));
    assert_eq!(place.record("test")["open"], false);
    let log = std::fs::read_to_string(place.file("test", "log")).unwrap();
    assert_eq!(log.lines().filter(|line| line.contains(" > ")).count(), 1);
}

#[test]
fn errors_are_reported_by_wait() {
    let place = start("claude-error", "error");
    assert!(fails(&place.run(&["wait", "test"])).contains("Claude Code: failed"));
}
