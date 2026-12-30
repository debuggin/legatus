use super::*;
use std::process::Child;

impl Api {
    fn claude(name: &str) -> Self {
        let api = Self::new(name);
        let path = api.place.file("config", "toml");
        let settings = fs::read_to_string(&path).unwrap().replace("openai", "anthropic");
        fs::write(path, settings).unwrap();
        api
    }

    fn claude_request(&self, path: &str) -> Request {
        let req = self.server.recv().unwrap();
        assert_eq!(req.url(), path);
        assert!(req.headers().iter().any(|h| h.field.equiv("x-api-key") && h.value.as_str() == TOKEN));
        assert!(req.headers().iter().any(|h| h.field.equiv("anthropic-version")));
        assert!(!req.headers().iter().any(|h| h.field.equiv("authorization")));
        req
    }

    fn claude_models(&self) {
        reply(self.claude_request("/v1/models"), 200, json!({"data":[{"id":"seed","max_tokens":12347,"max_input_tokens":98765}]}), None);
    }

    fn spawn(&self, args: &[&str]) -> Child {
        self.command(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
    }

    fn submit(&self) -> Child {
        fs::write(self.place.folder.join("jobs"), "{\"name\":\"one\",\"prompt\":\"a\"}\n{\"name\":\"two\",\"prompt\":\"b\"}\n").unwrap();
        self.spawn(&["start", "b", "--batch", "jobs", "--with", "sample", "--effort", "medium"])
    }
}

#[test]
fn claude_stream_cache_and_conversation() {
    let api = Api::claude("claude-chat");
    fs::write(api.place.folder.join("notes"), "oak").unwrap();
    succeeds(
        &api.command(&["start", "c", "read", "--with", "sample", "--effort", "low", "notes"])
            .env("LEGATUS_SAMPLE_EFFORT", "high")
            .output()
            .unwrap(),
    );
    api.claude_models();
    let mut req = api.claude_request("/v1/messages");
    let first: Value = serde_json::from_reader(req.as_reader()).unwrap();
    assert_eq!(first["max_tokens"], 12347);
    assert_eq!(first["stream"], true);
    assert_eq!(first["output_config"]["effort"], "low");
    let content = &first["messages"][0]["content"];
    assert_eq!(content[0], json!({"type":"text","text":"oak","cache_control":{"type":"ephemeral"}}));
    assert_eq!(content[1]["text"], "read");
    let mut writer = req.into_writer();
    open_stream(&mut writer);
    for event in [
        json!({"type":"message_start","message":{"usage":{"input_tokens":17,"cache_read_input_tokens":9,"output_tokens":1}}}),
        json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hidden"}}),
        json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"leaf"}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ] {
        writeln!(writer, "event: {}\ndata: {event}\n", event["type"].as_str().unwrap()).unwrap();
    }
    writer.flush().unwrap();
    drop(writer);
    assert_eq!(succeeds(&api.place.run(&["wait", "c"])), "leaf");
    assert!(api.log("c").contains("\"input_tokens\":17") && api.log("c").contains("\"output_tokens\":3"));
    succeeds(&api.command(&["say", "c", "again", "--files", "notes"]).output().unwrap());
    let mut req = api.claude_request("/v1/messages");
    let second: Value = serde_json::from_reader(req.as_reader()).unwrap();
    assert_eq!(second["messages"][1], json!({"role":"assistant","content":"leaf"}));
    assert_eq!(second["messages"][2]["content"][0], content[0]);
    reply(req, 200, json!({"content":[{"type":"text","text":"twig"}],"stop_reason":"end_turn"}), None);
    assert_eq!(succeeds(&api.place.run(&["wait", "c"])), "twig");
    assert!(succeeds(&api.place.run(&["read", "c"])).starts_with("leaf\ntwig\nc: ended, "));
}

#[test]
fn claude_wait_cutoff_and_refusal() {
    let api = Api::claude("claude-ends");
    succeeds(&api.command(&["start", "c", "ask", "--with", "sample"]).env("LEGATUS_SAMPLE_EFFORT", "high").output().unwrap());
    api.claude_models();
    reply(api.claude_request("/v1/messages"), 429, json!({"error":{"message":"busy"}}), Some("0"));
    let mut req = api.claude_request("/v1/messages");
    let sent: Value = serde_json::from_reader(req.as_reader()).unwrap();
    assert!(sent["output_config"].get("effort").is_none());
    reply(req, 200, json!({"content":[{"type":"text","text":"part"}],"stop_reason":"max_tokens"}), None);
    let out = api.place.run(&["wait", "c"]);
    assert_eq!(text(&out.stdout), "part");
    assert!(fails(&out).contains("max_tokens") && api.log("c").contains("Retry-After"));
    api.start("d", "ask");
    reply(api.claude_request("/v1/messages"), 200, json!({"content":[],"stop_reason":"refusal"}), None);
    assert!(fails(&api.place.run(&["wait", "d"])).contains("refusal"));
    api.start("e", "ask");
    reply(api.claude_request("/v1/messages"), 403, json!({"error":{"message":format!("forbidden {TOKEN}")}}), None);
    let why = fails(&api.place.run(&["wait", "e"]));
    assert!(why.contains("forbidden") && !why.contains(TOKEN));
}

#[test]
fn claude_batch_survives_exit_and_collects_partial_results_after_cancel() {
    let api = Api::claude("claude-batch");
    let start = api.submit();
    api.claude_models();
    let mut req = api.claude_request("/v1/messages/batches");
    let sent: Value = serde_json::from_reader(req.as_reader()).unwrap();
    let second = &sent["requests"][1];
    assert_eq!(second["custom_id"], "two");
    assert_eq!(second["params"]["max_tokens"], 12347);
    assert_eq!(second["params"]["output_config"]["effort"], "medium");
    assert!(second["params"].get("stream").is_none());
    reply(req, 200, json!({"id":"batch_7","processing_status":"in_progress"}), None);
    assert!(succeeds(&start.wait_with_output().unwrap()).contains("batch_7"));
    assert!(fails(&api.command(&["say", "b", "more"]).output().unwrap()).contains("batch"));
    assert!(fails(&api.command(&["start", "b", "other", "--with", "sample"]).output().unwrap()).contains("batch"));
    let stop = api.spawn(&["stop", "b"]);
    reply(api.claude_request("/v1/messages/batches/batch_7/cancel"), 200, json!({"processing_status":"canceling"}), None);
    succeeds(&stop.wait_with_output().unwrap());
    let wait = api.spawn(&["wait", "b"]);
    reply(api.claude_request("/v1/messages/batches/batch_7"), 200, json!({"processing_status":"canceling"}), Some("0"));
    reply(
        api.claude_request("/v1/messages/batches/batch_7"),
        200,
        json!({"processing_status":"ended","ended_at":"2024-03-01T00:00:00Z"}),
        None,
    );
    let success = json!({"custom_id":"one","result":{"type":"succeeded","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"leaf"}],"usage":{"input_tokens":3,"output_tokens":2}}}});
    let failure = json!({"custom_id":"two","result":{"type":"canceled"}});
    api.claude_request("/v1/messages/batches/batch_7/results")
        .respond(tiny_http::Response::from_string(format!("{failure}\n{success}\n")))
        .unwrap();
    let out = wait.wait_with_output().unwrap();
    assert!(fails(&out).contains("two"));
    let dir = std::path::PathBuf::from(text(&out.stdout));
    assert_eq!(fs::read_to_string(dir.join("one.txt")).unwrap(), "leaf");
    assert!(!dir.join("two.txt").exists());
    assert!(fails(&api.place.run(&["wait", "b"])).contains("two"));
    assert_eq!(api.log("b").matches("\"output_tokens\":2").count(), 1);
    let usage = api
        .place
        .command(&["usage", "2024-03"])
        .env("LEGATUS_SAMPLE_PRICES", r#"{"seed":{"batch_input":1,"batch_output":2}}"#)
        .output()
        .unwrap();
    let printed = succeeds(&usage);
    assert!(printed.contains("input=3 output=2") && printed.contains("$0.000007000"), "{printed}");
    assert!(!succeeds(&api.place.run(&["usage", "2024-02"])).contains("seed"));
}

#[test]
fn openai_batch_files_and_errors() {
    let api = Api::new("openai-batch");
    let start = api.submit();
    api.models(json!([{"id":"seed","max_completion_tokens":334}]));
    let mut upload = api.receive("/v1/files");
    let mut data = String::new();
    upload.as_reader().read_to_string(&mut data).unwrap();
    assert!(data.contains("\"custom_id\":\"one\"") && data.contains("\"max_completion_tokens\":334") && !data.contains("\"stream\""));
    reply(upload, 200, json!({"id":"f"}), None);
    let mut req = api.receive("/v1/batches");
    let sent: Value = serde_json::from_reader(req.as_reader()).unwrap();
    assert_eq!(sent, json!({"input_file_id":"f","endpoint":"/v1/chat/completions","completion_window":"24h"}));
    reply(req, 200, json!({"id":"b1","status":"validating"}), None);
    succeeds(&start.wait_with_output().unwrap());
    let wait = api.spawn(&["wait", "b"]);
    reply(api.receive("/v1/batches/b1"), 200, json!({"status":"completed","output_file_id":"out","error_file_id":"err"}), None);
    reply(
        api.receive("/v1/files/out/content"),
        200,
        json!({"custom_id":"two","response":{"status_code":200,"body":answer("stop","oak")}}),
        None,
    );
    reply(api.receive("/v1/files/err/content"), 200, json!({"custom_id":"one","error":{"message":format!("failed {TOKEN}")}}), None);
    let out = wait.wait_with_output().unwrap();
    let why = fails(&out);
    assert!(why.contains("one") && why.contains("failed") && !why.contains(TOKEN));
    assert_eq!(fs::read_to_string(std::path::PathBuf::from(text(&out.stdout)).join("two.txt")).unwrap(), "oak");
}

#[test]
fn usage_sums_a_utc_month_without_a_key() {
    let api = Api::new("usage");
    // Use both real ledgers, but put the replies in one declared month even across UTC midnight.
    let usage = || {
        let path = api.place.file("c", &format!("{}.usage", api.place.session("c")));
        let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let months = ledger["months"].as_object_mut().unwrap();
        assert_eq!(months.len(), 1);
        let counts = months.values_mut().next().unwrap().take();
        ledger["months"] = json!({"2024-02": counts});
        fs::write(path, ledger.to_string()).unwrap();
        succeeds(&api.place.run(&["usage", "2024-02"]))
    };
    api.start("c", "hi");
    api.models(json!([{"id":"seed"}]));
    api.chat(answer("stop", "done"));
    succeeds(&api.place.run(&["wait", "c"]));
    let out = usage();
    assert!(out.contains("sample seed") && out.contains("input=12") && !out.contains('$'), "{out}");
    api.start("c", "again");
    api.chat(answer("length", "part"));
    fails(&api.place.run(&["wait", "c"]));
    let path = api.place.file("config", "toml");
    fs::OpenOptions::new().append(true).open(path).unwrap().write_all(b"[providers.sample.prices.seed]\ninput=1.0\noutput=2.0\n").unwrap();
    let out = usage();
    assert!(out.contains("input=24") && out.contains("output=10") && out.contains("$0.000044"), "{out}");
    assert!(!succeeds(&api.place.run(&["usage", "2000-01"])).contains("seed"));
}

#[test]
fn usage_includes_existing_chat_logs_once_even_after_resuming() {
    let api = Api::new("legacy");
    // A chat retained from before the usage command. UTC midnight separates the two replies.
    let record = json!({"agent":[],"folder":api.place.folder,"session":"chat-123-456","options":[],"holder":1,"open":false,
        "ended":"end_turn","words":"b","notes":[],"chat":{"provider":"sample","model":"seed","messages":[]}});
    fs::write(api.place.file("old", "json"), record.to_string()).unwrap();
    fs::write(api.place.file("old","log"),concat!(
        "1709251199999 {\"answer\":\"a\",\"usage\":{\"prompt_tokens\":17,\"completion_tokens\":3}}\n",
        "1709251200000 {\"answer\":\"b\",\"usage\":{\"prompt_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":4},\"completion_tokens\":5}}\n"
    )).unwrap();
    let feb = || succeeds(&api.place.run(&["usage", "2024-02"]));
    assert!(feb().contains("input=17 output=3"));
    succeeds(&api.command(&["say", "old", "go"]).output().unwrap());
    api.models(json!([{"id":"seed"}]));
    api.chat(answer("stop", "c"));
    succeeds(&api.place.run(&["wait", "old"]));
    assert!(feb().contains("input=17 output=3"));
    let march = succeeds(&api.place.run(&["usage", "2024-03"]));
    assert!(march.contains("input=8 output=5 cache_read=4"), "{march}");
}

#[test]
fn reject_ambiguous_or_private_batch_rows_before_contact() {
    let api = Api::new("local-batch");
    for (rows, reason) in [
        (r#"{"name":"../elsewhere","prompt":"hi"}"#, "file name"),
        ("{\"name\":\"one\",\"prompt\":\"hi\"}\n{\"name\":\"ONE\",\"prompt\":\"hi\"}", "duplicate"),
        (r#"{"name":"one","prompt":"cove\u0072t"}"#, "private word"),
        (r#"{"name":"one","prompt":"fictional-test-value"}"#, "provider key"),
    ] {
        fs::write(api.place.folder.join("jobs"), rows).unwrap();
        let output = api
            .command(&["start", "local", "--batch", "jobs", "--with", "sample"])
            .env("LEGATUS_SAMPLE_SCAN", "true")
            .env("LEGATUS_PRIVATE_WORDS", r#"["covert"]"#)
            .output()
            .unwrap();
        let why = fails(&output);
        assert!(why.contains(reason) && !why.contains(TOKEN), "{why}");
        assert!(api.server.try_recv().unwrap().is_none());
    }
}
