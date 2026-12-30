//! Codex app-server over standard input and output. The wire names are from
//! `codex app-server generate-json-schema` (0.180.0, initialize and v2).

use std::collections::HashMap;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{Event, Held, Live, Order, Pipes, Receipt, Record, Result, Starter};

pub(crate) fn is_server(command: &[String]) -> bool {
    matches!(command, [program, mode, ..] if mode == "app-server" && crate::system::named(program, "codex"))
}

struct Server {
    pipes: Pipes,
    id: u64,
    notes: Vec<String>,
}

impl Server {
    async fn send(&mut self, message: Value) -> Result<()> {
        self.pipes.to.send(message.to_string()).await.map_err(|why| format!("writing to Codex: {why}"))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.id += 1;
        self.send(json!({"id":self.id, "method":method, "params":params})).await?;
        Ok(self.id)
    }

    async fn read(&mut self) -> Result<Value> {
        let line = self.pipes.from.next().await.ok_or("Codex closed its output")?.map_err(|why| why.to_string())?;
        serde_json::from_str(&line).map_err(|why| format!("invalid reply from Codex: {why}"))
    }

    // Both ends issue requests, with independent ids. No one here can grant permission or answer a question.
    async fn refuse(&mut self, message: &Value) -> Result<()> {
        let id = &message["id"];
        let method = message["method"].as_str().unwrap_or_default();
        self.notes.push(format!("Codex asked for {method} and was refused"));
        let result = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => json!({"decision":"decline"}),
            "item/permissions/requestApproval" => json!({"permissions":{}}),
            "mcpServer/elicitation/request" => json!({"action":"decline"}),
            _ => return self.send(json!({"id":id, "error":{"code":-32601,"message":"unsupported Codex request"}})).await,
        };
        self.send(json!({"id":id, "result":result})).await
    }

    /// During startup there is only one pending request. Notifications can precede its reply.
    async fn ask(&mut self, method: &str, params: Value, mut notify: impl FnMut(Value)) -> Result<Value> {
        let id = self.request(method, params).await?;
        loop {
            let message = self.read().await?;
            if message.get("method").is_some() {
                if message.get("id").is_some() {
                    self.refuse(&message).await?;
                } else {
                    notify(message);
                }
            } else if message["id"] == id {
                return reply(method, message);
            }
        }
    }

    async fn open(&mut self, order: &Order) -> Result<String> {
        let name = order.client_name.as_deref().unwrap_or("legatus");
        let client = json!({"name":name, "version":env!("CARGO_PKG_VERSION")});
        self.ask("initialize", json!({"clientInfo":client}), drop).await?;
        self.send(json!({"method":"initialized"})).await?;
        let mut params = json!({"cwd":order.folder});
        let method = if let Some(session) = &order.session {
            params["threadId"] = json!(session);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            "thread/start"
        };
        for (option, value) in &order.options {
            match option.as_str() {
                "model" => params["model"] = json!(value),
                "effort" => params["config"]["model_reasoning_effort"] = json!(value),
                _ => return Err(format!("unknown Codex option {option}, use --model or --effort")),
            }
        }
        let opened = self.ask(method, params, drop).await?;
        let session = opened["thread"]["id"].as_str().ok_or("Codex gave no thread id")?;
        if order.session.as_deref().is_some_and(|expected| session != expected) {
            return Err(format!("Codex resumed a different thread: {session}"));
        }
        for (option, value) in &order.options {
            let actual = &opened[if option == "model" { "model" } else { "reasoningEffort" }];
            if actual != value {
                return Err(format!("Codex was asked for {option} {value} and gave {actual}"));
            }
        }
        Ok(session.to_owned())
    }
}

fn reply(method: &str, mut message: Value) -> Result<Value> {
    if let Some(error) = message.get("error") {
        return Err(format!("{method}: {error}"));
    }
    message.get_mut("result").map(Value::take).ok_or_else(|| format!("{method}: Codex gave no result"))
}

fn input(thread: &str, words: &str) -> Value {
    json!({"threadId":thread,"input":[{"type":"text","text":words}]})
}

pub(super) async fn converse(
    pipes: Pipes,
    held: &Held,
    mut events: mpsc::UnboundedReceiver<Event>,
    starter: &mut Starter,
    kept: &mut Option<Record>,
) -> Result<()> {
    let mut server = Server { pipes, id: 0, notes: Vec::new() };
    let (opened, mut early) = super::while_opening(server.open(&held.order), &mut events, held.order.words.is_some())
        .await
        .ok_or("stopped before Codex had the words")?;
    let session = opened?;
    // A turn belongs to the process that ran it. A fresh server resuming after a crash has no live turn to interrupt.
    let Some(words) = &held.order.words else {
        *kept = held.left.clone().map(|left| Record { open: false, ..left });
        starter.report(Ok(session));
        return Ok(());
    };
    let begin = || held.begin(session.clone()).map_err(|why| why.to_string());
    let opening = (!held.order.on_turn.is_empty()).then(begin).transpose()?;
    // Codex can notify us before it answers the request. Keep those messages until we know the turn id.
    let mut pending = Vec::new();
    let started = server
        .ask("turn/start", input(&session, words), |message| {
            if matches!(message["method"].as_str(), Some("item/agentMessage/delta" | "item/completed" | "turn/completed")) {
                pending.push(message);
            }
        })
        .await?;
    let turn = started["turn"]["id"].as_str().ok_or("Codex gave no turn id")?;
    let record = kept.insert(match opening {
        Some(record) => record,
        None => begin()?,
    });
    let mut partial = None;
    for message in pending {
        notification(record, turn, &message, &held.live, &mut partial);
    }
    starter.report(Ok(session.clone()));
    let mut steers = HashMap::<u64, Receipt>::new();
    let mut interrupt = None;
    while record.open || !steers.is_empty() {
        tokio::select! {
            Some(event) = async {
                if let Some(event) = early.pop_front() { Some(event) } else { events.recv().await }
            }, if record.open => match event {
                Event::Say(words, _, heard) if interrupt.is_none() => {
                    let mut params = input(&session, &words);
                    params["expectedTurnId"] = json!(turn);
                    steers.insert(server.request("turn/steer", params).await?, heard);
                }
                Event::Stop if interrupt.is_none() => {
                    let params = json!({"threadId":session,"turnId":turn});
                    interrupt = Some(server.request("turn/interrupt", params).await?);
                }
                Event::Note(note) => record.notes.push(note),
                _ => {}
            },
            message = server.read() => {
                let message = message?;
                if message.get("method").is_some() {
                    if message.get("id").is_some() {
                        server.refuse(&message).await?;
                    } else {
                        notification(record, turn, &message, &held.live, &mut partial);
                    }
                } else if let Some(id) = message["id"].as_u64() {
                    if let Some(heard) = steers.remove(&id) {
                        let result = reply("turn/steer", message).and_then(|answer| {
                            if answer["turnId"] == turn { Ok(()) } else { Err("Codex did not confirm the active turn".into()) }
                        });
                        let _ = heard.send(result);
                    } else if Some(id) == interrupt {
                        // The acknowledgement alone doesn't mean the turn has ended.
                        reply("turn/interrupt", message)?;
                    }
                }
            },
        }
    }
    record.notes.append(&mut server.notes);
    Ok(())
}

fn notification(record: &mut Record, turn: &str, message: &Value, live: &Live, partial: &mut Option<String>) {
    let params = &message["params"];
    if params["threadId"] != record.session || !record.open {
        return;
    }
    match message["method"].as_str() {
        Some("item/agentMessage/delta") if params["turnId"] == turn => {
            if let (Some(id), Some(delta)) = (params["itemId"].as_str(), params["delta"].as_str())
                && !delta.is_empty()
            {
                let first = partial.as_deref() != Some(id);
                if first {
                    *partial = Some(id.into());
                }
                live.push(first, delta);
            }
        }
        Some("item/completed") if params["turnId"] == turn && params["item"]["type"] == "agentMessage" => {
            if let Some(text) = params["item"]["text"].as_str().filter(|text| !text.trim().is_empty()) {
                if partial.take().is_some_and(|id| params["item"]["id"] == id) {
                    live.complete(text);
                } else {
                    live.push(true, text);
                }
                record.words = text.to_owned();
            }
        }
        Some("turn/completed") if params["turn"]["id"] == turn => {
            let result = &params["turn"];
            record.ended = match result["status"].as_str() {
                Some("completed") => "end_turn".into(),
                Some("interrupted") => "cancelled".into(),
                _ => result["error"]["message"].as_str().unwrap_or("Codex turn failed").into(),
            };
            record.open = false;
        }
        _ => {}
    }
}
