//! A small Codex app-server for the command tests. Run as codex in a private test folder.

use std::io::{self, BufRead};

use serde_json::{Value, json};

fn say(text: &str) {
    let item = json!({"type":"agentMessage","id":"m","text":text});
    println!("{}", json!({"method":"item/completed","params":{"threadId":"thread","turnId":"turn","item":item}}));
}

fn delta(turn: &str, text: &str) {
    let params = json!({"threadId":"thread","turnId":turn,"itemId":"m","delta":text});
    println!("{}", json!({"method":"item/agentMessage/delta","params":params}));
}

fn complete(status: &str) {
    let turn = json!({"id":"turn","status":status,"items":[],"error":{"message":"could not finish"}});
    println!("{}", json!({"method":"turn/completed","params":{"threadId":"thread","turn":turn}}));
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("observe") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(std::env::args().nth(2).unwrap()).unwrap();
        writeln!(file, "{}", std::env::args().skip(3).collect::<Vec<_>>().join(" ")).unwrap();
        if std::env::args().nth(3).as_deref() == Some("start") && std::path::Path::new("deny").exists() {
            eprintln!("declined");
            std::process::exit(1);
        }
        return;
    }
    assert_eq!(std::env::args().nth(1).as_deref(), Some("app-server"));
    let mut initialized = false;
    let mut thread = false;
    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let (id, params) = (&message["id"], &message["params"]);
        let answer = |result: Value| println!("{}", json!({"id":id,"result":result}));
        let reject = || println!("{}", json!({"id":id,"error":{"code":-32602,"message":"refused"}}));
        let words = || {
            assert_eq!(params["threadId"], "thread");
            assert_eq!(params["input"][0]["type"], "text");
            params["input"][0]["text"].as_str().unwrap()
        };
        match message["method"].as_str() {
            Some("initialize") => {
                assert!(params["clientInfo"]["name"].is_string());
                answer(json!({"userAgent":"test"}));
            }
            Some("initialized") => initialized = true,
            Some("thread/start" | "thread/resume") => {
                assert!(initialized);
                assert_eq!(params["cwd"], std::env::current_dir().unwrap().to_str().unwrap());
                if message["method"] == "thread/resume" {
                    assert_eq!(params["threadId"], "thread");
                    assert_eq!(params["excludeTurns"], true);
                }
                thread = true;
                answer(json!({"thread":{"id":"thread"},"model":"small","reasoningEffort":"high"}));
            }
            Some("turn/start") => {
                assert!(thread);
                if words() == "reject" {
                    reject();
                    continue;
                }
                say("early");
                if words() == "stream" {
                    delta("turn", "Part ");
                }
                answer(json!({"turn":{"id":"turn","status":"inProgress","items":[]}}));
                match words() {
                    "stream" => {
                        delta("turn", "ü\n");
                        delta("old", "stale");
                        println!(
                            "{}",
                            json!({"method":"item/reasoning/textDelta","params":{"threadId":"thread","turnId":"turn","delta":"private"}})
                        );
                    }
                    "work" => {}
                    "fail" => complete("failed"),
                    "early" => complete("completed"),
                    "ask" => println!("{}", json!({"id":id,"method":"item/commandExecution/requestApproval","params":{}})),
                    text => {
                        say(text);
                        println!(
                            "{}",
                            json!({"method":"item/completed","params":{"threadId":"other","turnId":"turn",
                            "item":{"type":"agentMessage","text":"somebody else"}}})
                        );
                        complete("completed");
                    }
                }
            }
            Some("turn/steer") => {
                assert_eq!(params["expectedTurnId"], "turn");
                match words() {
                    "reject" => reject(),
                    text => {
                        say(text);
                        if text == "enough" {
                            complete("completed");
                        }
                        answer(json!({"turnId":"turn"}));
                    }
                }
            }
            Some("turn/interrupt") => {
                assert_eq!(params, &json!({"threadId":"thread","turnId":"turn"}));
                answer(json!({}));
                say("interrupted after acknowledgement");
                complete("interrupted");
            }
            None => {
                assert_eq!(message["result"]["decision"], "decline");
                say("refused");
                complete("completed");
            }
            other => panic!("unexpected method: {other:?}"),
        }
    }
}
