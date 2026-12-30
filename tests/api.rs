#[path = "api/extended.rs"]
mod extended;
mod place;
#[path = "../examples/test_api.rs"]
#[allow(dead_code)]
mod server;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use place::{Place, fails, succeeds, text};
use serde_json::{Value, json};
use server::{answer, reply};
use tiny_http::{Request, Server};

const TOKEN: &str = "fictional-test-value";

#[test]
fn a_long_answer_crosses_a_proxy_that_cuts_silent_connections() {
    let api = Api::new("proxy");
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    api.configure(&format!("http://{}/v1", proxy.local_addr().unwrap()), false);
    let origin = api.server.server_addr().to_ip().unwrap();
    api.start("a", "hi");
    let (client, _) = proxy.accept().unwrap();
    let cut = client.try_clone().unwrap();
    let relay = thread::spawn(move || {
        let server = TcpStream::connect(origin).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                let _ = std::io::copy(&mut &client, &mut &server);
                let _ = server.shutdown(Shutdown::Write);
            });
            let result = std::io::copy(&mut &server, &mut &client);
            let _ = client.shutdown(Shutdown::Both);
            result
        })
    });
    api.models(json!([{"id":"a"}]));
    let mut request = api.receive("/v1/chat/completions");
    let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
    // A non-streaming origin stays silent until the whole answer is ready.
    // Cut that connection at the first letter, regardless of how long it took.
    if body["stream"] != true {
        cut.shutdown(Shutdown::Both).unwrap();
        panic!("the proxy cut a silent response: streaming was not requested");
    }
    assert_eq!(body["stream_options"]["include_usage"], true);
    let mut writer = request.into_writer();
    open_stream(&mut writer);
    let mut prefix = String::new();
    for letter in "marble".chars() {
        delta(&mut writer, &letter.to_string());
        prefix.push(letter);
        api.until_live("a", &prefix);
    }
    write!(
        writer,
        "data: {}\r\n\r\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"completion_tokens":6}})
    )
    .unwrap();
    writer.flush().unwrap();
    drop(writer);
    let output = api.place.run(&["wait", "a"]);
    relay.join().unwrap().unwrap();
    assert_eq!(succeeds(&output), "marble");
    assert!(api.log("a").contains("\"completion_tokens\":6"));
}

fn open_stream(writer: &mut impl Write) {
    write!(writer, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n: ready\n\n").unwrap();
}

fn delta(writer: &mut impl Write, text: &str) {
    writeln!(writer, "data: {}\n", json!({"choices":[{"index":0,"delta":{"content":text}}]})).unwrap();
    writer.flush().unwrap();
}

#[test]
fn read_shows_only_chat_text_even_before_the_stream_ends() {
    let api = Api::new("read-stream");
    let read = || succeeds(&api.place.run(&["read", "a"]));
    api.start("a", "question");
    api.models(json!([{"id":"a"}]));
    assert!(read().starts_with("a: at work, "));
    succeeds(&api.command(&["say", "a", "more"]).output().unwrap());
    api.chat(answer("stop", "first"));
    let mut req = api.receive("/v1/chat/completions");
    let _: Value = serde_json::from_reader(req.as_reader()).unwrap();
    let mut writer = req.into_writer();
    open_stream(&mut writer);
    delta(&mut writer, "second fictional-");
    delta(&mut writer, "test-value");
    api.until_live("a", "first\nsecond [redacted]");
    delta(&mut writer, "!");
    writeln!(writer, "data: {}\n\ndata: [DONE]\n", json!({"choices":[{"finish_reason":"stop"}]})).unwrap();
    writer.flush().unwrap();
    drop(writer);
    assert_eq!(succeeds(&api.place.run(&["wait", "a"])), "second [redacted]!");
    assert!(read().starts_with("first\nsecond [redacted]!\na: ended, "));
    assert!(!fs::read_to_string(api.place.file("a", "json")).unwrap().contains(TOKEN));
}

#[test]
fn interrupted_streams_keep_their_text_without_replaying_or_leaking_a_key() {
    for task in ["cancel", "now", "eof", "length", "error"] {
        let api = Api::new(&format!("stream-{task}"));
        api.start(task, "hi");
        api.models(json!([{"id":"a"}]));
        let mut req = api.receive("/v1/chat/completions");
        let _: Value = serde_json::from_reader(req.as_reader()).unwrap();
        let mut body = Vec::new();
        delta(&mut body, "first fictional-");
        delta(&mut body, "test-value");
        match task {
            "cancel" | "now" => {
                let mut writer = req.into_writer();
                open_stream(&mut writer);
                writer.write_all(&body).unwrap();
                writer.flush().unwrap();
                api.until_live(task, "first [redacted]");
                let mut cmd = api.place.command(&["stop", task]);
                if task == "now" {
                    cmd.arg("--now");
                }
                succeeds(&cmd.output().unwrap());
            }
            _ => {
                match task {
                    "eof" => delta(&mut body, "more"),
                    "length" => write!(
                        body,
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"choices":[{"finish_reason":"length"}],"usage":{"completion_tokens":7}})
                    )
                    .unwrap(),
                    _ => write!(body, "data: {}\n\n", json!({"error":{"message":format!("denied {TOKEN}")}})).unwrap(),
                }
                req.respond(
                    tiny_http::Response::from_data(body)
                        .with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
                )
                .unwrap();
            }
        }
        let output = api.place.run(&["wait", task]);
        let why = fails(&output);
        assert!(
            why.contains(match task {
                "now" => "--now",
                "cancel" => "cancelled",
                "error" => "denied",
                "length" => "length",
                _ => "incomplete",
            }),
            "{why}"
        );
        let expected = if task == "eof" { "first [redacted]more" } else { "first [redacted]" };
        assert_eq!(text(&output.stdout), expected, "{task}");
        assert!(!api.log(task).contains(TOKEN) && !why.contains(TOKEN));
        assert!(api.server.try_recv().unwrap().is_none());
    }
}

struct Api {
    place: Place,
    server: Server,
}

impl Api {
    fn new(name: &str) -> Self {
        let api = Self { place: Place::new(name), server: server::listen() };
        api.configure(&api.url(), false);
        api
    }

    fn url(&self) -> String {
        format!("http://{}/v1/", self.server.server_addr())
    }

    fn configure(&self, url: &str, scan: bool) {
        let settings = format!(
            r#"[providers.sample]
kind = "openai"
url = "{url}"
key = {{ env = "SAMPLE_CREDENTIAL" }}
scan = {scan}
"#
        );
        fs::write(self.place.file("config", "toml"), settings).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = self.place.command(args);
        cmd.env("SAMPLE_CREDENTIAL", TOKEN);
        cmd
    }

    fn start(&self, task: &str, words: &str) {
        succeeds(&self.command(&["start", task, words, "--with", "sample"]).output().unwrap());
    }

    fn until_live(&self, task: &str, words: &str) {
        let prefix = format!("{words}\n{task}: at work, ");
        place::until("live answer", || succeeds(&self.place.run(&["read", task])).starts_with(&prefix));
    }

    fn receive(&self, path: &str) -> Request {
        let req = self.server.recv().unwrap();
        assert_eq!(req.url(), path);
        assert!(req.headers().iter().any(|h| h.field.equiv("Authorization") && h.value.as_str() == format!("Bearer {TOKEN}")));
        req
    }

    fn models(&self, data: Value) {
        reply(self.receive("/v1/models"), 200, json!({"data":data}), None);
    }

    fn chat(&self, response: Value) -> Value {
        let mut req = self.receive("/v1/chat/completions");
        let body = serde_json::from_reader(req.as_reader()).unwrap();
        reply(req, 200, response, None);
        body
    }

    fn log(&self, task: &str) -> String {
        fs::read_to_string(self.place.file(task, "log")).unwrap()
    }

    fn cache(&self) -> std::path::PathBuf {
        fs::read_dir(self.place.folder.join("home"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "models"))
            .expect("saved model list")
    }
}

#[test]
fn tasks_share_one_discovery_even_during_a_cold_start() {
    let api = Api::new("cold");
    let tasks = ["one", "two", "three", "four"];
    for task in tasks {
        api.start(task, "hi");
    }
    api.models(json!([{"id":"spring","ignored":TOKEN}]));
    for _ in tasks {
        assert_eq!(api.chat(answer("stop", "ok"))["model"], "spring");
    }
    for task in tasks {
        succeeds(&api.place.run(&["wait", task]));
    }
    api.start("later", "hi");
    assert_eq!(api.chat(answer("stop", "ok"))["model"], "spring");
    succeeds(&api.place.run(&["wait", "later"]));
    assert!(!fs::read_to_string(api.cache()).unwrap().contains(TOKEN));
    succeeds(&api.command(&["start", "fresh", "hi", "--with", "sample", "--model", "summer"]).output().unwrap());
    api.models(json!([{"id":"spring"},{"id":"summer"}]));
    assert_eq!(api.chat(answer("stop", "ok"))["model"], "summer");
    succeeds(&api.place.run(&["wait", "fresh"]));
    succeeds(&api.command(&["start", "missing", "hi", "--with", "sample", "--model", "fall"]).output().unwrap());
    api.models(json!([{"id":"summer"}]));
    assert!(fails(&api.place.run(&["wait", "missing"])).contains("summer"));
    assert!(api.server.try_recv().unwrap().is_none());
}

#[test]
fn cache_follows_the_base_url_across_provider_names_and_key_rotation() {
    let api = Api::new("addresses");
    api.start("first", "hi");
    api.models(json!([{"id":"spring"}]));
    api.chat(answer("stop", "ok"));
    succeeds(&api.place.run(&["wait", "first"]));

    let path = api.place.file("config", "toml");
    let settings = fs::read_to_string(&path).unwrap().replace("providers.sample", "providers.other");
    fs::write(&path, settings).unwrap();
    let mut second = api.command(&["start", "second", "hi", "--with", "other"]);
    succeeds(&second.env("SAMPLE_CREDENTIAL", "rotated-value").output().unwrap());
    let mut req = api.server.recv().unwrap();
    assert_eq!(req.url(), "/v1/chat/completions");
    assert!(req.headers().iter().any(|h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer rotated-value"));
    let body: Value = serde_json::from_reader(req.as_reader()).unwrap();
    assert_eq!(body["model"], "spring");
    reply(req, 200, answer("stop", "ok"), None);
    succeeds(&api.place.run(&["wait", "second"]));

    let other = format!("http://{}/v2", api.server.server_addr());
    succeeds(&api.command(&["start", "third", "hi", "--with", "other"]).env("LEGATUS_OTHER_URL", other).output().unwrap());
    reply(api.receive("/v2/models"), 200, json!({"data":[{"id":"summer"}]}), None);
    reply(api.receive("/v2/chat/completions"), 200, answer("stop", "ok"), None);
    succeeds(&api.place.run(&["wait", "third"]));
    assert_eq!(api.place.record("third")["chat"]["model"], "summer");
}

#[test]
fn conversation_uses_live_limits_and_counts_and_keeps_no_key() {
    let api = Api::new("chat");
    fs::write(api.place.folder.join("part"), "one").unwrap();
    let mut start =
        api.command(&["start", "a", "read", "--with", "sample", "part", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    start.stdin.take().unwrap().write_all(b"two").unwrap();
    succeeds(&start.wait_with_output().unwrap());
    api.models(json!([{"id":"new","max_output_tokens":12789,"context_length":34567}]));
    let first = api.chat(answer("stop", &format!("ready {TOKEN}")));
    assert_eq!(first["model"], "new");
    assert_eq!(first["max_tokens"], 12789);
    assert_eq!(first["messages"][0]["content"], "read\n\none\n\ntwo");
    let words = succeeds(&api.place.run(&["wait", "a"]));
    assert!(words.starts_with("ready") && !words.contains(TOKEN));
    let old = std::time::SystemTime::now() - Duration::from_secs(5 * 60);
    fs::File::options().write(true).open(api.cache()).unwrap().set_modified(old).unwrap();
    succeeds(&api.command(&["say", "a", "again"]).output().unwrap());
    api.models(json!([{"id":"new","max_output_tokens":50000}]));
    let next = api.chat(answer("stop", "done"));
    assert_eq!(next["max_tokens"], 50000);
    assert_eq!(next["messages"][1], json!({"role":"assistant","content":words}));
    assert_eq!(next["messages"][2], json!({"role":"user","content":"again"}));
    assert_eq!(succeeds(&api.place.run(&["wait", "a"])), "done");
    assert_eq!(api.log("a").matches("\"completion_tokens\":5").count(), 2);
    assert!(api.log("a").contains("34567"));
    fs::write(api.cache(), "{broken").unwrap();
    api.start("b", "new");
    api.models(json!([{"id":"another","context_length":6000}]));
    let body = api.chat(answer("stop", "ok"));
    assert_eq!(body["model"], "another");
    assert!(body.get("max_tokens").is_none());
    succeeds(&api.place.run(&["wait", "b"]));
    api.start("c", "error");
    reply(api.receive("/v1/chat/completions"), 403, json!({"error":{"message":format!("denied {TOKEN}")}}), None);
    let error = fails(&api.place.run(&["wait", "c"]));
    assert!(error.contains("denied") && !error.contains(TOKEN));
    for entry in fs::read_dir(api.place.folder.join("home")).unwrap() {
        assert!(!fs::read_to_string(entry.unwrap().path()).unwrap().contains(TOKEN));
    }
}

#[test]
fn overrides_and_strict_settings() {
    let api = Api::new("settings");
    let config = api.place.file("config", "toml");
    fs::write(&config, format!("[providers.sample]\nkey = '{TOKEN}'\n")).unwrap();
    let error = fails(&api.command(&["start", "bad", "hi", "--with", "sample"]).output().unwrap());
    assert!(error.contains("line 2") && error.contains("env") && !error.contains(TOKEN), "{error}");
    api.configure("https://example.invalid", true);
    let settings = fs::read_to_string(&config).unwrap().replace("openai", "other");
    for removed in ["model = 'wrong'", "effort = 'low'", "[agents.worker]\nclient_name = 'someone'"] {
        fs::write(&config, format!("{settings}{removed}\n")).unwrap();
        let error = fails(&api.command(&["start", "bad", "hi", "--with", "sample"]).output().unwrap());
        assert!(error.contains("line 6") && error.contains("unknown setting"), "{error}");
    }
    fs::write(&config, &settings).unwrap();
    for model in ["unspecified", "b"] {
        let mut cmd = api.command(&["start", model, "hi", "--with", "sample"]);
        cmd.env_remove("SAMPLE_CREDENTIAL")
            .env("LEGATUS_SAMPLE_KIND", "openai")
            .env("LEGATUS_SAMPLE_URL", api.url())
            .env("LEGATUS_SAMPLE_KEY", TOKEN)
            .env("LEGATUS_SAMPLE_MODEL", "a")
            .env("LEGATUS_SAMPLE_SCAN", "false");
        if model == "b" {
            cmd.args(["--model", "b"]);
        }
        succeeds(&cmd.output().unwrap());
        if model == "unspecified" {
            api.models(json!([{"id":"a"},{"id":"b"}]));
            assert!(fails(&api.place.run(&["wait", model])).contains("choose a model with --model from: a, b"));
            continue;
        }
        assert_eq!(api.chat(answer("stop", "ok"))["model"], model);
        succeeds(&api.place.run(&["wait", model]));
    }
}

#[test]
fn waits_on_rate_refusals_while_another_request_finishes() {
    let api = Api::new("rates");
    api.start("slow", "hi");
    api.models(json!([{"id":"a"}]));
    // Keep the refusal in force for the whole test. Only stop releases the waiter.
    reply(api.receive("/v1/chat/completions"), 429, json!({"error":"busy"}), Some("86400"));
    let mut wait = api.place.command(&["wait", "slow"]).stderr(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut progress = BufReader::new(wait.stderr.take().unwrap()).lines();
    let note = progress.next().unwrap().unwrap();
    assert!(note.contains("429") && note.contains("busy") && note.contains("Retry-After"), "{note}");
    api.start("fast", "hi");
    api.chat(answer("stop", "ok"));
    assert_eq!(succeeds(&api.place.run(&["wait", "fast"])), "ok");
    succeeds(&api.place.run(&["stop", "slow"]));
    assert!(progress.any(|line| line.unwrap().contains("cancelled")));
    assert_eq!(wait.wait().unwrap().code(), Some(1));
}

#[test]
fn retries_use_the_server_delay_or_double_the_backoff_for_this_request() {
    let api = Api::new("backoff");
    api.start("a", "hi");
    reply(api.receive("/v1/models"), 429, json!({"error":"busy"}), Some("0"));
    api.models(json!([{"id":"a"}]));
    reply(api.receive("/v1/chat/completions"), 429, json!({"error":"later"}), None);
    reply(api.receive("/v1/chat/completions"), 429, json!({"error":"still busy"}), None);
    api.chat(answer("stop", "back"));
    assert_eq!(succeeds(&api.place.run(&["wait", "a"])), "back");
    let log = api.log("a");
    assert!(log.contains("waiting 0ns (Retry-After): 429 Too Many Requests: busy"), "{log}");
    assert!(log.contains("waiting 1s (backoff): 429 Too Many Requests: later"), "{log}");
    assert!(log.contains("waiting 2s (backoff): 429 Too Many Requests: still busy"), "{log}");
}

#[test]
fn a_queued_followup_uses_the_preceding_answer_and_its_own_files() {
    let api = Api::new("queued");
    api.start("a", "question");
    let model = json!([{"id":"one","context_window":60000,"max_completion_tokens":12345}]);
    api.models(model);
    fs::write(api.place.folder.join("lines"), "extra").unwrap();
    succeeds(&api.command(&["say", "a", "next", "--files", "lines"]).output().unwrap());
    let first = api.chat(answer("stop", "answer"));
    let second = api.chat(answer("stop", "last"));
    assert_eq!(succeeds(&api.place.run(&["wait", "a"])), "last");
    assert_eq!(second["messages"][1]["content"], "answer");
    assert_eq!(second["messages"][2]["content"], "next\n\nextra");
    assert_eq!(first["max_completion_tokens"], 12345);
    assert!(api.log("a").contains("60000"));
}

#[test]
fn only_listed_whole_words_and_gitleaks_rules_are_private() {
    let api = Api::new("files");
    api.configure(&api.url(), true);
    let config = api.place.file("config", "toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("private_words = [\"Town\", \"small town\"]\n{settings}")).unwrap();
    let allowed = "Small township\nreader@example.org\nhttp://studio.internal/docs\n+Co-Authored-By: Someone\n/home/exampleperson";
    fs::write(api.place.folder.join(".env"), allowed).unwrap();
    succeeds(&api.command(&["start", "a", "hi", "--with", "sample", ".env"]).env("TEST_SECRET", allowed).output().unwrap());
    api.models(json!([{"id":"a"}]));
    assert_eq!(api.chat(answer("stop", "ok"))["messages"][0]["content"], format!("hi\n\n{allowed}"));
    succeeds(&api.place.run(&["wait", "a"]));
    let config = api.place.folder.join("rules.toml");
    fs::write(&config, "[[rules]]\nid='colour'\ndescription='fixture'\nregex='purple-mountain'\n").unwrap();
    succeeds(&api.command(&["start", "b", "first\npurple-mountain", "--with", "sample"]).env("GITLEAKS_CONFIG", config).output().unwrap());
    let error = fails(&api.place.run(&["wait", "b"]));
    assert!(error.contains("colour at line 2") && !error.contains("purple-mountain"), "{error}");
    assert!(api.server.try_recv().unwrap().is_none());
}

#[test]
fn stop_during_an_open_request() {
    let api = Api::new("cancel");
    api.start("a", "hi");
    api.models(json!([{"id":"a"}]));
    let _held = api.receive("/v1/chat/completions");
    succeeds(&api.place.run(&["stop", "a"]));
    assert!(fails(&api.place.run(&["wait", "a"])).contains("cancelled"));
}

#[test]
fn incomplete_answers_still_print() {
    let api = Api::new("partial");
    for (task, reason, words) in [("a", "length", "part"), ("b", "stop", r#"{"unfinished":"value"#), ("c", "stop", "the ending is")] {
        let mut cmd = api.command(&["start", task, "hi", "--with", "sample"]);
        if task == "c" {
            cmd.args(["--ends-with", "END"]);
        }
        succeeds(&cmd.output().unwrap());
        if task == "a" {
            api.models(json!([{"id":"a"}]));
        }
        api.chat(answer(reason, words));
        let output = api.place.run(&["wait", task]);
        assert!(fails(&output).contains("incomplete"));
        assert_eq!(text(&output.stdout), words);
        assert!(api.log(task).contains("completion_tokens"));
    }
}

#[test]
fn scan_before_even_the_model_list_and_only_when_enabled() {
    let api = Api::new("gate");
    api.configure(&api.url(), true);
    let config = api.place.file("config", "toml");
    let settings = fs::read_to_string(&config).unwrap();
    let check = |task: &str, input: &str, expected: &str| {
        let mut cmd = api.command(&["start", task, input, "--with", "sample"]);
        if task == "missing" {
            cmd.env("PATH", "").env_remove("GITLEAKS_BIN");
        }
        succeeds(&cmd.output().unwrap());
        let error = fails(&api.place.run(&["wait", task]));
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains(input) && !api.log(task).contains(input));
        assert!(api.server.try_recv().unwrap().is_none());
    };
    let missing = api.command(&["start", "list", "ordinary text", "--with", "sample"]).output().unwrap();
    assert!(fails(&missing).contains("private_words"));
    let other = settings.replace("providers.sample", "providers.other");
    fs::write(&config, format!("private_words = [\"FictionalTown\", \"Pink Forest\"]\n{settings}\n{other}")).unwrap();
    check("word", "first\nfictionaltown", "line 2");
    succeeds(&api.command(&["start", "other", "first\nPink Forest", "--with", "other"]).output().unwrap());
    let error = fails(&api.place.run(&["wait", "other"]));
    assert!(error.contains("private word at line 2") && !error.contains("Pink Forest"));
    assert!(api.server.try_recv().unwrap().is_none());
    check("key", TOKEN, "provider key");
    check("missing", "ordinary text", "gitleaks");
    let fake = ["ghp_", &"abcdef123".repeat(4)].concat();
    check("secret", &format!("first\n{fake}"), "gitleaks");
    succeeds(
        &api.command(&["start", "ok", "FictionalTown", "--with", "sample"])
            .env("LEGATUS_PRIVATE_WORDS", r#"["a different value"]"#)
            .output()
            .unwrap(),
    );
    api.models(json!([{"id":"a"}]));
    api.chat(answer("stop", "ok"));
    succeeds(&api.place.run(&["wait", "ok"]));
    succeeds(&api.command(&["say", "ok", "again"]).output().unwrap());
    assert!(fails(&api.place.run(&["wait", "ok"])).contains("private word"));
    assert!(api.server.try_recv().unwrap().is_none());
    api.configure(&api.url(), false);
    api.start("off", "FictionalTown");
    api.chat(answer("stop", "ok"));
    succeeds(&api.place.run(&["wait", "off"]));
}
