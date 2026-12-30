//! A Claude Code stream for the command tests. Run as claude.exe in a private folder.

use std::io::{self, BufRead};

use serde_json::{Value, json};

fn answer(text: &str) {
    let content = json!([{"type":"thinking","thinking":"private"},{"type":"text","text":text}]);
    println!("{}", json!({"type":"assistant","message":{"content":content}}));
    println!("{}", json!({"type":"result","subtype":"success","is_error":false,"result":text}));
}

fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    for pair in [["--model", "small"], ["--effort", "high"], ["--input-format", "stream-json"], ["--output-format", "stream-json"]] {
        assert!(args.windows(2).any(|a| a == pair));
    }
    assert!(args.iter().any(|arg| arg == "--replay-user-messages"));
    assert!(std::env::var_os("TEST_EXCLUDED").is_none());
    let resumed = args.windows(2).any(|a| a == ["--resume", "one"]);
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let mut message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if message["type"] == "control_request" {
            assert_eq!(message["request"]["subtype"], "interrupt");
            let reply = json!({"subtype":"success","request_id":message["request_id"]});
            println!("{}", json!({"type":"control_response","response":reply}));
            return;
        }
        assert_eq!(message["type"], "user");
        if index == 0 {
            println!("{}", json!({"type":"system","subtype":"init","session_id":"one"}));
            if resumed {
                println!("{}", json!({"type":"result","subtype":"success","origin":{"kind":"task-notification"},"result":""}));
            }
        } else if message["message"]["content"] == "second" {
            // The first result crossed the second prompt on the pipes.
            answer("first");
        }
        message["isReplay"] = json!(true);
        println!("{message}");
        match message["message"]["content"].as_str().unwrap() {
            "first" => {}
            "work" => {
                println!("{}", json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"shell"}]}));
                answer("running");
            }
            "finish" => {
                assert_eq!(index, 1);
                println!("{}", json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
                println!(
                    "{}",
                    json!({"type":"assistant","parent_tool_use_id":"tool","message":{"content":[{"type":"text","text":"nested"}]}})
                );
                answer("finished");
            }
            "again" => {
                assert!(resumed);
                answer("remembered");
            }
            "error" => println!("{}", json!({"type":"result","subtype":"error_during_execution","is_error":true,"errors":["failed"]})),
            words => answer(words),
        }
    }
}
