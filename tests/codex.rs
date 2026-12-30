//! Commands against examples/test_codex.rs. No installed agent, credentials or network.

mod place;

use std::fs;
use std::path::Path;

use place::{Place, fails, succeeds, text};
use serde_json::{Value, json};

#[test]
fn a_callback_admits_each_holder_before_its_prompt_and_sees_its_end() {
    let place = server("codex-turn");
    let agent = place.folder.join(place::exe("codex"));
    let events = place.folder.join("events");
    let agent = agent.to_str().unwrap();
    let args = [
        "start",
        "one",
        "--on-turn",
        agent,
        "--on-turn",
        "observe",
        "--on-turn",
        events.to_str().unwrap(),
        "work",
        "--",
        agent,
        "app-server",
    ];
    fs::write(place.folder.join("deny"), "").unwrap();
    assert!(fails(&place.run(&args)).contains("declined"));
    assert!(!fs::read_to_string(place.file("one", "log")).unwrap().contains("turn/start"));
    fs::remove_file(place.folder.join("deny")).unwrap();
    succeeds(&place.run(&args));
    succeeds(&place.run(&["reap"]));
    succeeds(&place.run(&["stop", "one"]));
    succeeds(&place.run(&["say", "one", "hello"]));
    succeeds(&place.run(&["wait", "one"]));
    assert_eq!(fs::read_to_string(events).unwrap(), "start one thread\nend one thread\n".repeat(3));
}

fn server(name: &str) -> Place {
    let place = Place::new(name);
    let example = Path::new(env!("CARGO_BIN_EXE_legatus")).with_file_name(place::exe("examples/test_codex"));
    fs::copy(example, place.folder.join(place::exe("codex"))).unwrap();
    place
}

fn start(place: &Place, words: &str) {
    succeeds(&place.run(&[
        "start",
        "one",
        "--client-name",
        "My launcher",
        "--model",
        "small",
        "--effort",
        "high",
        words,
        "--",
        &place::exe("./codex"),
        "app-server",
    ]));
}

#[test]
fn read_assembles_deltas_across_start_and_replaces_them_on_completion() {
    let place = server("codex-read");
    start(&place, "stream");
    place::until("two deltas", || succeeds(&place.run(&["read", "one"])).starts_with("early\nPart ü\n\none: at work, "));
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "enough");
    assert!(succeeds(&place.run(&["read", "one"])).starts_with("early\nenough\none: ended, "));
}

#[test]
fn steer_interrupt_and_resume_the_same_thread() {
    let place = server("codex-interrupt");
    start(&place, "work");
    assert!(fails(&place.run(&["say", "one", "reject"])).contains("turn/steer"));
    succeeds(&place.run(&["say", "one", "more"]));
    succeeds(&place.run(&["stop", "one"]));
    assert!(fails(&place.run(&["wait", "one"])).contains("cancelled"));
    assert_eq!(place.record("one")["words"], "interrupted after acknowledgement");
    succeeds(&place.run(&["say", "one", "hello \"again\"\nü"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "hello \"again\"\nü");
    let log = fs::read_to_string(place.file("one", "log")).unwrap();
    let sent: Vec<Value> = log.lines().filter_map(|line| line.split_once(" > ")).map(|(_, s)| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(
        sent.iter().map(|v| v["method"].as_str().unwrap()).collect::<Vec<_>>(),
        [
            "initialize",
            "initialized",
            "thread/start",
            "turn/start",
            "turn/steer",
            "turn/steer",
            "turn/interrupt",
            "initialize",
            "initialized",
            "thread/resume",
            "turn/start",
        ]
    );
    for start in [0, 7] {
        assert_eq!(sent[start]["params"]["clientInfo"]["name"], "My launcher");
        let options = &sent[start + 2]["params"];
        assert_eq!(options["model"], "small");
        assert_eq!(options["config"], json!({"model_reasoning_effort":"high"}));
    }
}

#[test]
fn messages_and_receipts_can_arrive_either_side_of_the_turn_reply() {
    let place = server("codex-order");
    start(&place, "early");
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "early");
    start(&place, "work");
    succeeds(&place.run(&["say", "one", "enough"]));
    assert_eq!(succeeds(&place.run(&["wait", "one"])), "enough");
    start(&place, "ask");
    let waited = place.run(&["wait", "one"]);
    assert_eq!(succeeds(&waited), "refused");
    assert!(text(&waited.stderr).contains("requestApproval"));
}

#[test]
fn mismatches_and_errors_reach_the_right_command() {
    let place = server("codex-error");
    for flag in ["--model", "--effort", "--client-name", "--unknown"] {
        let output = place.run(&["start", "one", flag, "", "hello", "--", &place::exe("./codex"), "app-server"]);
        assert_eq!(output.status.code(), Some(2));
    }
    for (flag, value) in [("--model", "large"), ("--effort", "low")] {
        let why = fails(&place.run(&["start", "one", flag, value, "hello", "--", &place::exe("./codex"), "app-server"]));
        assert!(why.contains(value), "{why}");
    }
    let why = fails(&place.run(&["start", "one", "reject", "--", &place::exe("./codex"), "app-server"]));
    assert!(why.contains("turn/start") && why.contains("refused"), "{why}");
    start(&place, "fail");
    assert!(fails(&place.run(&["wait", "one"])).contains("could not finish"));
}
