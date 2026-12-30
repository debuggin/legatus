//! An API conversation belongs to the local task. Each request carries the earlier turns.
pub mod batch;
mod claude;
mod config;
mod models;
pub mod usage;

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

use crate::holder::{Event, Live, Order, Starter};
use crate::record::{Place, Record};
use crate::{Result, scan};
use config::Provider;

#[derive(Clone, Serialize, Deserialize)]
pub struct Chat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch: Option<batch::Batch>,
    provider: String,
    pub model: Option<String>,
    pub ending: Option<String>,
    pub effort: Option<String>,
    messages: Vec<Message>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Message {
    role: String,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<String>,
}

impl Chat {
    pub fn new(provider: &str) -> Self {
        Self { provider: provider.to_owned(), model: None, ending: None, effort: None, messages: Vec::new(), batch: None }
    }
}

pub fn files(files: &[&str]) -> Result<Option<String>> {
    let mut text = String::new();
    for (index, &file) in files.iter().enumerate() {
        if index != 0 {
            text.push_str("\n\n");
        }
        if file == "-" {
            io::stdin().read_to_string(&mut text).map_err(|why| format!("stdin: {why}"))?;
        } else {
            let problem = |why| format!("file {}: {why}", index + 1);
            text.push_str(&fs::read_to_string(file).map_err(problem)?);
        }
    }
    Ok((!files.is_empty()).then_some(text))
}

pub async fn run(
    place: Place,
    order: Order,
    previous: Option<Record>,
    starter: &mut Starter,
    mut events: mpsc::UnboundedReceiver<Event>,
    mut ended: oneshot::Receiver<()>,
    (progress, live): (watch::Sender<String>, Live),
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
    if chat.effort.is_none() {
        chat.effort.clone_from(&provider.effort);
    }
    if chat.messages.iter().any(|m| m.contains(&provider.key))
        || [Some(&chat.provider), chat.model.as_ref(), chat.ending.as_ref(), chat.effort.as_ref()]
            .into_iter()
            .flatten()
            .any(|value| value.contains(&provider.key))
    {
        return Err("the conversation contains the provider key".into());
    }
    let new = order.session.is_none();
    live.redact(&provider.key);
    let mut api = Api::new(&place, provider, new, Some(progress))?;
    if new {
        File::create(place.file("err")).map_err(|why| format!("err: {why}"))?;
    }
    let batch = if chat.batch.is_some() {
        let path = order.folder.join(order.words.as_deref().unwrap());
        Some(api.submit(&mut chat, &path).await.map_err(|why| api.provider.redact(&why))?)
    } else {
        None
    };
    live.turn();
    let mut record = Record {
        recent: batch.is_none().then(|| live.snapshot()),
        client_name: None,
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
    if let Some(id) = batch {
        starter.report(Ok(id));
        return Ok(());
    }
    starter.report(Ok(record.session.clone()));
    let mut pending = VecDeque::from([(order.words.expect("a chat message"), order.files)]);
    while let Some((words, files)) = pending.pop_front() {
        live.turn();
        let prompt = Message::user(words, files, api.provider.anthropic);
        let mut answer = Answer::default();
        record.ended.clear();
        let result = {
            let request = api.ask(record.chat.as_mut().unwrap(), &prompt, &mut answer, &live);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    _ = &mut ended => break Err("stopped with --now".into()),
                    event = events.recv() => match event {
                        Some(Event::Say(words, files, heard)) => {
                            pending.push_back((words,files));
                            let _ = heard.send(Ok(()));
                        }
                        _ => break Err("cancelled".into()),
                    },
                    result = &mut request => break result,
                }
            }
        };
        // Keep complete events even if stop dropped the request. A key can span several deltas.
        let chat = record.chat.as_mut().unwrap();
        record.recent = Some(live.snapshot());
        record.words = api.provider.redact(&answer.text);
        if !record.words.is_empty() || answer.reason.is_some() || !answer.usage.is_null() {
            api.log(json!({"answer":record.words,"finish_reason":answer.reason,"usage":answer.usage}))?;
            if !answer.usage.is_null() {
                usage::Counts::from_server(&answer.usage).save(&place, &record.session, chat, jiff::Timestamp::now())?;
            }
        }
        if !record.words.is_empty() {
            chat.messages.push(prompt);
            chat.messages.push(Message { role: "assistant".into(), content: record.words.clone(), files: None });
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
    progress: Option<watch::Sender<String>>,
    log: File,
}

impl Api {
    fn new(place: &Place, provider: Provider, new: bool, progress: Option<watch::Sender<String>>) -> Result<Self> {
        let log = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(new)
            .append(!new)
            .open(place.file("log"))
            .map_err(|why| format!("log: {why}"))?;
        let client = Client::builder()
            .user_agent(concat!("legatus/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(network)?;
        Ok(Self { provider, client, progress, log })
    }
    fn log(&mut self, entry: Value) -> Result<()> {
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        writeln!(self.log, "{time} {}", self.provider.redact(&entry.to_string())).map_err(|why| format!("log: {why}"))
    }

    async fn send(&mut self, request: RequestBuilder) -> Result<Response> {
        let request = if self.provider.anthropic {
            request.header("x-api-key", &self.provider.key).header("anthropic-version", anthropic::Client::API_VERSION)
        } else {
            request.bearer_auth(&self.provider.key)
        };
        // Retry-After is measured in seconds. Start with one unit and double only this request's delay.
        let mut delay = Duration::from_secs(1);
        loop {
            let response = request.try_clone().ok_or("invalid HTTP request")?.send().await.map_err(network)?;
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
            if let Some(progress) = &self.progress {
                progress.send_replace(note + "\n");
            } else {
                eprintln!("{note}");
            }
            tokio::time::sleep(wait).await;
            if let Some(progress) = &self.progress {
                progress.send_replace(String::new());
            }
            delay = delay.saturating_mul(2);
        }
    }

    async fn ask(&mut self, chat: &mut Chat, prompt: &Message, answer: &mut Answer, live: &Live) -> Result<()> {
        if prompt.contains(&self.provider.key) {
            return Err("message contains the provider key".into());
        }
        let messages: Vec<_> = chat.messages.iter().chain([prompt]).collect();
        if let Some(words) = &self.provider.private_words {
            let text = messages.iter().flat_map(|m| m.files.iter().chain([&m.content])).map(String::as_str).collect::<Vec<_>>().join("\n");
            scan::check(words, &text).await?;
        }

        let model = self.model(chat.model.as_deref()).await?;
        let id = model.id.as_str();
        if id.contains(&self.provider.key) {
            return Err("invalid model id".into());
        }
        chat.model = Some(id.into());
        let mut body = model.params(&messages, chat.effort.as_deref(), self.provider.anthropic)?;
        body["stream"] = true.into();
        let path = if self.provider.anthropic {
            "messages"
        } else {
            body["stream_options"] = json!({"include_usage":true});
            "chat/completions"
        };
        let context = model.context_length.or(model.context_window).or(model.max_input_tokens);
        let maximum = model.maximum();
        self.log(json!({"model":id,"context_length":context,"max_tokens":maximum,"prompt":prompt}))?;
        let response = self.send(self.client.post(format!("{}/{path}", self.provider.url)).json(&body)).await?;
        answer.read(response, self.provider.anthropic, live).await
    }
}

impl Message {
    fn user(mut content: String, files: Option<String>, anthropic: bool) -> Self {
        let mut files = files;
        if !anthropic && let Some(text) = files.take() {
            content.push_str("\n\n");
            content.push_str(&text);
        }
        Self { role: "user".into(), content, files }
    }

    fn contains(&self, key: &str) -> bool {
        self.content.contains(key) || self.files.as_ref().is_some_and(|text| text.contains(key))
    }
}

impl models::Model {
    fn maximum(&self) -> Option<u64> {
        self.max_tokens.or(self.max_output_tokens).or(self.max_completion_tokens)
    }

    fn params(&self, messages: &[&Message], effort: Option<&str>, anthropic: bool) -> Result<Value> {
        if anthropic {
            return claude::params(self, messages, effort);
        }
        let mut body = json!({"model":self.id,"messages":messages});
        if let Some(level) = effort {
            body["reasoning_effort"] = level.into();
        }
        if let Some(max) = self.maximum() {
            let field = if self.max_output_tokens.is_some() || self.max_tokens.is_some() { "max_tokens" } else { "max_completion_tokens" };
            body[field] = max.into();
        }
        Ok(body)
    }
}

#[derive(Default)]
struct Answer {
    text: String,
    reason: Option<String>,
    usage: Value,
}

impl Answer {
    async fn read(&mut self, response: Response, anthropic: bool, live: &Live) -> Result<()> {
        let kind = response.headers().get(CONTENT_TYPE).and_then(|h| h.to_str().ok()).unwrap_or_default();
        if !kind.split(';').next().unwrap_or_default().trim().eq_ignore_ascii_case("text/event-stream") {
            self.accept(response.json().await.map_err(network)?, anthropic)?;
            live.push(true, &self.text);
            return Ok(());
        }
        let mut events = sse_stream::SseStream::from_bytes_stream(response.bytes_stream());
        while let Some(event) = events.next().await {
            let Some(data) = event.map_err(|_| "incomplete answer (stream interrupted)")?.data else { continue };
            if !anthropic && data.trim() == "[DONE]" {
                return Ok(());
            }
            let event: Value = serde_json::from_str(&data).map_err(|_| "incomplete answer (invalid stream event)")?;
            if anthropic && event["type"] == "message_stop" {
                return Ok(());
            }
            let before = self.text.len();
            self.accept(event, anthropic)?;
            live.push(before == 0, &self.text[before..]);
        }
        let end = if anthropic { "message_stop" } else { "[DONE]" };
        Err(format!("incomplete answer (stream ended without {end})"))
    }

    fn accept(&mut self, mut part: Value, anthropic: bool) -> Result<()> {
        if let Some(error) = part.get("error").filter(|error| !error.is_null()) {
            return Err(error["message"].as_str().or_else(|| error.as_str()).map(str::to_owned).unwrap_or_else(|| error.to_string()));
        }
        if anthropic {
            return self.claude(part);
        }
        if !part["usage"].is_null() {
            self.usage = part["usage"].take();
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
    if !matches!(reason, "stop" | "end_turn") || text.is_empty() {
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
