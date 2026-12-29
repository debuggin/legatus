//! An API conversation belongs to the local task. Each request carries the earlier turns.
mod config;

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::time::{Duration, SystemTime};

use futures::StreamExt;
use reqwest::{
    Client, RequestBuilder, Response, StatusCode,
    header::{CONTENT_TYPE, RETRY_AFTER},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::holder::{Event, Order, Starter};
use crate::record::{Place, Record};
use crate::{Result, scan};
use config::Provider;

#[derive(Clone, Serialize, Deserialize)]
pub struct Chat {
    provider: String,
    pub model: Option<String>,
    pub ending: Option<String>,
    messages: Vec<Message>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Message {
    role: String,
    content: String,
}

impl Chat {
    pub fn new(provider: &str) -> Self {
        Self { provider: provider.to_owned(), model: None, ending: None, messages: Vec::new() }
    }

    pub fn append(&self, words: &[&str], files: &[&str]) -> Result<String> {
        let mut text = words.join(" ");
        if files.is_empty() {
            return Ok(text);
        }
        let provider = Provider::read(&self.provider)?;
        for (index, &file) in files.iter().enumerate() {
            text.push_str("\n\n");
            if file == "-" {
                io::stdin().read_to_string(&mut text).map_err(|why| format!("stdin: {why}"))?;
            } else {
                let problem = |why| format!("file {}: {why}", index + 1);
                let path = fs::canonicalize(file).map_err(problem)?;
                if let Some(private) = &provider.scan
                    && (scan::sensitive(&path) || scan::sensitive(file.as_ref()) || fs::canonicalize(private).as_ref().ok() == Some(&path))
                {
                    return Err(format!("sensitive file at position {}", index + 1));
                }
                text.push_str(&fs::read_to_string(path).map_err(problem)?);
            }
        }
        Ok(text)
    }
}

pub async fn run(
    place: Place,
    order: Order,
    previous: Option<Record>,
    starter: &mut Starter,
    mut events: mpsc::UnboundedReceiver<Event>,
    mut ended: oneshot::Receiver<()>,
    progress: watch::Sender<String>,
) -> Result<()> {
    // Another say may have completed between reading the record and acquiring the pipe.
    let mut chat = if let Some(session) = &order.session {
        previous
            .filter(|record| &record.session == session)
            .and_then(|record| record.chat)
            .ok_or("the conversation changed before it could be resumed")?
    } else {
        order.chat.expect("an API order")
    };
    let provider = Provider::read(&chat.provider)?;
    if chat.model.is_none() {
        chat.model.clone_from(&provider.model);
    }
    if chat.messages.iter().any(|m| m.content.contains(&provider.key))
        || [&chat.provider, chat.model.as_deref().unwrap_or_default(), chat.ending.as_deref().unwrap_or_default()]
            .iter()
            .any(|value| value.contains(&provider.key))
    {
        return Err("the conversation contains the provider key".into());
    }
    let new = order.session.is_none();
    let log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(new)
        .append(!new)
        .open(place.file("log"))
        .map_err(|why| format!("log: {why}"))?;
    if new {
        File::create(place.file("err")).map_err(|why| format!("err: {why}"))?;
    }
    let client = Client::builder()
        .user_agent(concat!("legatus/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(network)?;
    let mut api = Api { provider, client, progress, log };
    let mut record = Record {
        agent: vec![],
        folder: order.folder,
        session: order.session.unwrap_or_else(|| {
            let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
            format!("chat-{}-{time}", std::process::id())
        }),
        options: vec![],
        environment: vec![],
        holder: std::process::id(),
        // No remote agent has a turn to close after the socket goes away.
        open: false,
        ended: String::new(),
        words: String::new(),
        notes: Vec::new(),
        chat: Some(chat),
    };
    let save = |record: &Record| place.write(record).map_err(|why| format!("record: {why}"));
    save(&record)?;
    starter.report(Ok(record.session.clone()));
    let mut pending = VecDeque::from([order.words.expect("a chat message")]);
    while let Some(words) = pending.pop_front() {
        let mut answer = Answer::default();
        record.ended.clear();
        let result = {
            let request = api.ask(record.chat.as_mut().unwrap(), &words, &mut answer);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    _ = &mut ended => break Err("stopped with --now".into()),
                    event = events.recv() => match event {
                        Some(Event::Say(words, heard)) => {
                            pending.push_back(words);
                            let _ = heard.send(());
                        }
                        _ => break Err("cancelled".into()),
                    },
                    result = &mut request => break result,
                }
            }
        };
        // Keep complete events even if stop dropped the request. A key can span several deltas.
        let chat = record.chat.as_mut().unwrap();
        record.words = api.provider.redact(&answer.text);
        if !record.words.is_empty() || answer.reason.is_some() || !answer.usage.is_null() {
            api.log(json!({"answer":record.words,"finish_reason":answer.reason,"usage":answer.usage}))?;
        }
        if !record.words.is_empty() {
            chat.messages.push(Message { role: "user".into(), content: words });
            chat.messages.push(Message { role: "assistant".into(), content: record.words.clone() });
        }
        let ending = chat.ending.take();
        let result = result.and_then(|()| complete(answer.reason.as_deref().unwrap_or("missing"), &record.words, ending.as_deref()));
        if let Err(error) = result {
            record.ended = api.provider.redact(&error);
            if !pending.is_empty() {
                record.notes.push("the queued messages were not sent".into());
            }
            save(&record)?;
            return Ok(());
        }
        if pending.is_empty() {
            record.ended = "end_turn".into();
        }
        save(&record)?;
    }
    Ok(())
}

struct Api {
    provider: Provider,
    client: Client,
    progress: watch::Sender<String>,
    log: File,
}

impl Api {
    fn log(&mut self, entry: Value) -> Result<()> {
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        writeln!(self.log, "{time} {}", self.provider.redact(&entry.to_string())).map_err(|why| format!("log: {why}"))
    }

    async fn send(&mut self, request: RequestBuilder) -> Result<Response> {
        let request = request.bearer_auth(&self.provider.key);
        // Retry-After is measured in seconds. Start with one unit and double only this request's delay.
        let mut delay = Duration::from_secs(1);
        loop {
            let response = request.try_clone().expect("a buffered request").send().await.map_err(network)?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let retry = response.headers().get(RETRY_AFTER).and_then(|h| h.to_str().ok()).and_then(retry_after);
            let bytes = response.bytes().await.map_err(network)?;
            let parsed = serde_json::from_slice::<Value>(&bytes);
            let raw = String::from_utf8_lossy(&bytes);
            let error = parsed.as_ref().ok().and_then(|v| v.get("error"));
            let message = error.and_then(|e| e["message"].as_str().or_else(|| e.as_str())).unwrap_or(&raw);
            let reason = self.provider.redact(&format!("{status}: {message}"));
            if status != StatusCode::TOO_MANY_REQUESTS {
                return Err(reason);
            }
            let wait = retry.unwrap_or(delay);
            let why = if retry.is_some() { "Retry-After" } else { "backoff" };
            let note = format!("waiting {wait:?} ({why}): {reason}");
            self.log(json!({"waiting":note}))?;
            self.progress.send_replace(note + "\n");
            tokio::time::sleep(wait).await;
            self.progress.send_replace(String::new());
            delay = delay.saturating_mul(2);
        }
    }

    async fn ask(&mut self, chat: &mut Chat, words: &str, answer: &mut Answer) -> Result<()> {
        if words.contains(&self.provider.key) {
            return Err("message contains the provider key".into());
        }
        let prompt = Message { role: "user".into(), content: words.into() };
        let messages: Vec<_> = chat.messages.iter().chain([&prompt]).collect();
        if let Some(path) = &self.provider.scan {
            let text = messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
            scan::check(path, &text).await?;
        }

        let list = self.send(self.client.get(format!("{}/models", self.provider.url))).await?.json::<Value>().await.map_err(network)?;
        let models = list["data"].as_array().ok_or("no model list in the server's reply")?;
        let model = match &chat.model {
            Some(name) => models.iter().find(|m| m["id"] == *name),
            None if models.len() == 1 => models.first(),
            None => None,
        }
        .ok_or_else(|| {
            let names = models.iter().filter_map(|m| m["id"].as_str()).collect::<Vec<_>>().join(", ");
            format!("choose a model with --model from: {names}")
        })?;
        let id = model["id"].as_str().ok_or("model without an id")?;
        if id.contains(&self.provider.key) {
            return Err("invalid model id".into());
        }
        chat.model = Some(id.into());
        let mut body = json!({"model":id,"messages":messages,"stream":true,"stream_options":{"include_usage":true}});
        let context = model["context_length"].as_u64().or_else(|| model["context_window"].as_u64());
        let maximum = model["max_output_tokens"].as_u64().or_else(|| model["max_completion_tokens"].as_u64());
        if let Some(max) = maximum {
            let field = if model["max_output_tokens"].is_u64() { "max_tokens" } else { "max_completion_tokens" };
            body[field] = max.into();
        }
        self.log(json!({"model":id,"context_length":context,"max_tokens":maximum,"prompt":messages.last()}))?;
        let response = self.send(self.client.post(format!("{}/chat/completions", self.provider.url)).json(&body)).await?;
        answer.read(response).await
    }
}

#[derive(Default)]
struct Answer {
    text: String,
    reason: Option<String>,
    usage: Value,
}

impl Answer {
    async fn read(&mut self, response: Response) -> Result<()> {
        let kind = response.headers().get(CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or_default();
        if !kind.split(';').next().unwrap_or_default().trim().eq_ignore_ascii_case("text/event-stream") {
            return self.accept(response.json().await.map_err(network)?);
        }
        let mut events = sse_stream::SseStream::from_bytes_stream(response.bytes_stream());
        while let Some(event) = events.next().await {
            let Some(data) = event.map_err(|_| "incomplete answer (stream interrupted)")?.data else { continue };
            if data.trim() == "[DONE]" {
                return Ok(());
            }
            self.accept(serde_json::from_str(&data).map_err(|_| "incomplete answer (invalid stream event)")?)?;
        }
        Err("incomplete answer (stream ended without [DONE])".into())
    }

    fn accept(&mut self, mut part: Value) -> Result<()> {
        if !part["usage"].is_null() {
            self.usage = part["usage"].take();
        }
        if let Some(error) = part.get("error").filter(|error| !error.is_null()) {
            return Err(error["message"].as_str().or_else(|| error.as_str()).map(str::to_owned).unwrap_or_else(|| error.to_string()));
        }
        let choice = &part["choices"][0];
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.reason = Some(reason.into());
        }
        if let Some(words) = choice["delta"]["content"].as_str().or_else(|| choice["message"]["content"].as_str()) {
            self.text.push_str(words);
        }
        Ok(())
    }
}

fn complete(reason: &str, answer: &str, ending: Option<&str>) -> Result<()> {
    let text = answer.trim();
    if reason != "stop" || text.is_empty() {
        return Err(format!("incomplete answer (finish_reason={reason})"));
    }
    if ending.is_some_and(|last| !text.ends_with(last)) {
        return Err("incomplete answer (expected ending missing)".into());
    }
    if text.starts_with(['{', '[']) && serde_json::from_str::<Value>(text).is_err_and(|error| error.is_eof()) {
        return Err("incomplete JSON answer".into());
    }
    Ok(())
}

fn retry_after(value: &str) -> Option<Duration> {
    value
        .parse()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| httpdate::parse_http_date(value).ok().map(|date| date.duration_since(SystemTime::now()).unwrap_or_default()))
}

fn network(error: reqwest::Error) -> String {
    error.without_url().to_string()
}
