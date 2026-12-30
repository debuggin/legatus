//! Claude Code's newline-delimited stream-json protocol. A result ends a prompt, but the
//! same process can still be running a command and will answer its completion notification.

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::mpsc;

use super::{Event, Held, Order, Pipes, Record, Result, Starter};

pub(super) fn is_cli(command: &[String]) -> bool {
    crate::system::named(&command[0], "claude")
}

pub(super) fn configure(command: &mut Command, order: &Order) -> Result<()> {
    command.args([
        "-p",
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--replay-user-messages",
        "--permission-prompts",
        "none",
    ]);
    if let Some(session) = &order.session {
        command.args(["--resume", session]);
    }
    for (option, value) in &order.options {
        match option.as_str() {
            "model" | "effort" => command.arg(format!("--{option}")).arg(value),
            _ => return Err(format!("unknown Claude Code option {option}, use --model or --effort")),
        };
    }
    Ok(())
}

async fn prompt(pipes: &mut Pipes, words: &str) -> Result<()> {
    let message = json!({"type":"user","message":{"role":"user","content":words},"parent_tool_use_id":null,"session_id":""});
    pipes.to.send(message.to_string()).await.map_err(|why| format!("writing to Claude Code: {why}"))
}

async fn read(pipes: &mut Pipes) -> Result<Value> {
    let line = pipes.from.next().await.ok_or("Claude Code closed its output")?.map_err(|why| why.to_string())?;
    serde_json::from_str(&line).map_err(|why| format!("invalid reply from Claude Code: {why}"))
}

fn failure(message: &Value) -> String {
    let detail = message["result"]
        .as_str()
        .filter(|text| !text.is_empty())
        .or_else(|| message["errors"][0].as_str())
        .or_else(|| message["subtype"].as_str())
        .unwrap_or("no result");
    format!("Claude Code: {detail}")
}

async fn open(pipes: &mut Pipes, order: &Order) -> Result<String> {
    prompt(pipes, order.words.as_deref().expect("a prompt")).await?;
    loop {
        let message = read(pipes).await?;
        if message["type"] == "result" {
            return Err(failure(&message));
        }
        if message["type"] == "system" && message["subtype"] == "init" {
            let session = message["session_id"].as_str().filter(|id| !id.is_empty()).ok_or("Claude Code gave no session id")?;
            if order.session.as_deref().is_some_and(|id| id != session) {
                return Err(format!("Claude Code opened another session: {session}"));
            }
            return Ok(session.into());
        }
    }
}

pub(super) async fn converse(
    mut pipes: Pipes,
    held: &Held,
    mut events: mpsc::UnboundedReceiver<Event>,
    starter: &mut Starter,
    kept: &mut Option<Record>,
) -> Result<()> {
    let (opened, mut early) =
        super::while_opening(open(&mut pipes, &held.order), &mut events, true).await.ok_or("stopped before Claude Code had the words")?;
    let session = opened?;
    let record = match kept {
        Some(record) if record.session != session => return Err(format!("Claude Code opened another session: {session}")),
        Some(record) => record,
        None => kept.insert(held.begin(session.clone()).map_err(|why| why.to_string())?),
    };
    starter.report(Ok(session));
    let mut background = false;
    let mut answered = false;
    let mut stopping = false;
    let mut pending = None;
    loop {
        tokio::select! {
            Some(event) = async {
                if let Some(event) = early.pop_front() { Some(event) } else { events.recv().await }
            } => match event {
                Event::Say(words, _, heard) if !stopping => {
                    prompt(&mut pipes, &words).await?;
                    // A result already in flight belongs to the previous prompt. Claude can fold
                    // several inputs into one answer, so wait for the last input to be replayed.
                    pending = Some(words);
                    let _ = heard.send(Ok(()));
                }
                Event::Stop if !stopping => {
                    let interrupt = json!({"type":"control_request","request_id":"stop","request":{"subtype":"interrupt"}});
                    pipes.to.send(interrupt.to_string()).await.map_err(|why| why.to_string())?;
                    stopping = true;
                }
                Event::Note(note) => record.notes.push(note),
                _ => {}
            },
            message = read(&mut pipes) => {
                let message = message?;
                if !message["parent_tool_use_id"].is_null() {
                    continue;
                }
                match message["type"].as_str() {
                    Some("control_response") if stopping && message["response"]["request_id"] == "stop" => {
                        if message["response"]["subtype"] != "success" {
                            record.notes.push("Claude Code did not accept the interrupt".into());
                        }
                        record.ended = "cancelled".into();
                        break;
                    }
                    Some("system") if message["subtype"] == "background_tasks_changed" => {
                        background = !message["tasks"].as_array().ok_or("invalid Claude Code task list")?.is_empty();
                    }
                    Some("user") if message["isReplay"] == true && message["message"]["content"].as_str() == pending.as_deref() => {
                        pending = None;
                    }
                    Some("assistant") => {
                        let mut first = true;
                        for block in message["message"]["content"].as_array().into_iter().flatten() {
                            if block["type"] == "text" && let Some(text) = block["text"].as_str().filter(|s| !s.is_empty()) {
                                held.live.push(first, text);
                                first = false;
                            }
                        }
                    }
                    Some("result") if !stopping => {
                        // On resume Claude can first report a task interrupted in the previous process.
                        if !answered && message["origin"]["kind"] == "task-notification" {
                            continue;
                        }
                        answered = true;
                        if message["is_error"] == true || message["subtype"] != "success" {
                            record.ended = failure(&message);
                            break;
                        }
                        if let Some(text) = message["result"].as_str().filter(|s| !s.trim().is_empty()) {
                            if held.live.snapshot().latest != text {
                                held.live.push(true, text);
                            }
                            text.clone_into(&mut record.words);
                        }
                        if !background && pending.is_none() {
                            record.ended = "end_turn".into();
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    record.open = false;
    Ok(())
}
