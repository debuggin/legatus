//! A submitted batch belongs to the server. Only wait needs to poll, and it can start over.
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use reqwest::{
    Response,
    header::{CONTENT_TYPE, RETRY_AFTER},
    multipart,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt;
use tokio_util::io::StreamReader;

use super::usage::Counts;
use super::{Answer, Api, Chat, Message, Provider, complete, network, retry_after};
use crate::record::{Place, Record};
use crate::{Result, scan};

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Batch {
    id: String,
    names: BTreeSet<String>,
}

impl Record {
    pub fn pending_batch(&self) -> bool {
        self.ended.is_empty() && self.chat.as_ref().is_some_and(|c| c.batch.is_some())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    name: String,
    prompt: String,
}

fn questions(path: &std::path::Path) -> Result<Vec<Question>> {
    let mut names = BTreeSet::new();
    let mut questions = Vec::new();
    for (index, line) in fs::read_to_string(path).map_err(|e| format!("batch file: {e}"))?.lines().enumerate() {
        let bad = |why: &str| format!("batch line {}: {why}", index + 1);
        let q: Question = serde_json::from_str(line).map_err(|_| bad("expected a JSON object with name and prompt"))?;
        // Names are both custom IDs and Windows file stems. Never use a path supplied in a result.
        let name = q.name.to_ascii_uppercase();
        if name.is_empty()
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (name.len() == 4 && (name.starts_with("COM") || name.starts_with("LPT")) && matches!(name.as_bytes()[3], b'1'..=b'9'))
        {
            return Err(bad("use a file name of letters, digits, underscores or hyphens"));
        }
        if !names.insert(name) {
            return Err(bad("duplicate name"));
        }
        questions.push(q);
    }
    if questions.is_empty() {
        return Err("empty batch".into());
    }
    Ok(questions)
}

fn id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
        .ok_or_else(|| "missing or invalid server ID".into())
}

impl Api {
    fn batches(&self) -> String {
        let path = if self.provider.anthropic { "messages/batches" } else { "batches" };
        format!("{}/{path}", self.provider.url)
    }

    pub(super) async fn submit(&mut self, chat: &mut Chat, path: &std::path::Path) -> Result<String> {
        let questions = questions(path)?;
        if questions.iter().any(|q| q.name.contains(&self.provider.key) || q.prompt.contains(&self.provider.key)) {
            return Err("batch contains the provider key".into());
        }
        if let Some(words) = &self.provider.private_words {
            let text = questions.iter().flat_map(|q| [q.name.as_str(), q.prompt.as_str()]).collect::<Vec<_>>().join("\n");
            scan::check(words, &text).await?;
        }
        let model = self.model(chat.model.as_deref()).await?;
        if model.id.contains(&self.provider.key) {
            return Err("invalid model id".into());
        }
        chat.model = Some(model.id.clone());
        let anthropic = self.provider.anthropic;
        let mut names = BTreeSet::new();
        let mut requests = Vec::new();
        let mut lines = Vec::new();
        let endpoint = "/v1/chat/completions";
        for q in questions {
            let prompt = Message::user(q.prompt, None, anthropic);
            let params = model.params(&[&prompt], chat.effort.as_deref(), anthropic)?;
            if anthropic {
                requests.push(json!({"custom_id":q.name,"params":params}));
            } else {
                let row = json!({"custom_id":q.name,"method":"POST","url":endpoint,"body":params});
                serde_json::to_writer(&mut lines, &row).expect("JSON value");
                lines.push(b'\n');
            }
            names.insert(q.name);
        }
        let body = if anthropic {
            json!({"requests":requests})
        } else {
            // Keep the multipart body replayable for the same Retry-After rule as every other request.
            let form =
                multipart::Form::new().text("purpose", "batch").part("file", multipart::Part::bytes(lines).file_name("requests.jsonl"));
            let content_type = format!("multipart/form-data; boundary={}", form.boundary());
            let mut stream = form.into_stream();
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                bytes.extend_from_slice(&chunk.map_err(network)?);
            }
            let upload = self.client.post(format!("{}/files", self.provider.url)).header(CONTENT_TYPE, content_type).body(bytes);
            let file: Value = self.send(upload).await?.json().await.map_err(network)?;
            json!({"input_file_id":id(&file["id"])?,"endpoint":endpoint,"completion_window":"24h"})
        };
        let reply: Value = self.send(self.client.post(self.batches()).json(&body)).await?.json().await.map_err(network)?;
        let remote = id(&reply["id"])?;
        if remote.contains(&self.provider.key) {
            return Err("invalid batch ID".into());
        }
        chat.batch = Some(Batch { id: remote.into(), names });
        Ok(remote.into())
    }

    async fn poll(&mut self, url: &str) -> Result<Value> {
        loop {
            let response = self.send(self.client.get(url)).await?;
            let delay = response.headers().get(RETRY_AFTER).and_then(|h| h.to_str().ok()).and_then(retry_after);
            let batch: Value = response.json().await.map_err(network)?;
            match batch["processing_status"].as_str().or_else(|| batch["status"].as_str()) {
                Some("ended" | "completed" | "failed" | "expired" | "cancelled") => return Ok(batch),
                Some("in_progress" | "validating" | "finalizing" | "canceling" | "cancelling") => {}
                _ => return Err("unknown batch status".into()),
            }
            tokio::time::sleep(delay.unwrap_or(Duration::from_mins(1))).await;
        }
    }

    async fn results(&mut self, place: &Place, record: &mut Record, url: &str) -> Result<()> {
        let status = self.poll(url).await?;
        let mut paths = Vec::new();
        if self.provider.anthropic {
            paths.push(format!("{url}/results"));
        } else {
            for field in ["output_file_id", "error_file_id"] {
                if !status[field].is_null() {
                    paths.push(format!("{}/files/{}/content", self.provider.url, id(&status[field])?));
                }
            }
        }
        let directory = place.file(&record.session);
        fs::create_dir_all(&directory).map_err(|e| format!("results: {e}"))?;
        let chat = record.chat.as_ref().unwrap();
        let mut missing = chat.batch.as_ref().unwrap().names.clone();
        let mut counts = Counts::default();
        for path in paths {
            let response = self.send(self.client.get(path)).await?;
            self.read_results(response, &directory, &mut missing, &mut record.notes, &mut counts).await?;
        }
        for name in missing {
            let reason = status["errors"]["data"][0]["message"].as_str().or_else(|| status["status"].as_str()).unwrap_or("missing result");
            record.notes.push(self.provider.redact(&format!("{name}: no answer ({reason})")));
        }
        let when = status["ended_at"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| {
                ["completed_at", "cancelled_at", "expired_at", "failed_at"]
                    .iter()
                    .find_map(|field| status[field].as_i64().and_then(|s| jiff::Timestamp::from_second(s).ok()))
            })
            .unwrap_or_else(jiff::Timestamp::now);
        counts.save(place, &record.session, chat, when)?;
        record.words = directory.display().to_string();
        record.ended = if record.notes.is_empty() { "end_turn".into() } else { format!("{} failed in batch", record.notes.len()) };
        Ok(())
    }

    async fn read_results(
        &mut self,
        response: Response,
        dir: &std::path::Path,
        missing: &mut BTreeSet<String>,
        failures: &mut Vec<String>,
        counts: &mut Counts,
    ) -> Result<()> {
        let mut lines = StreamReader::new(response.bytes_stream().map_err(io::Error::other)).lines();
        while let Some(line) = lines.next_line().await.map_err(|_| "batch download interrupted")? {
            let mut row: Value = serde_json::from_str(&line).map_err(|_| "invalid batch result")?;
            let name = row["custom_id"].as_str().and_then(|s| missing.take(s)).ok_or("unexpected or repeated result name")?;
            let mut answer = Answer::default();
            let result = answer
                .read_row(&mut row, self.provider.anthropic)
                .and_then(|()| complete(answer.reason.as_deref().unwrap_or("missing"), &answer.text, None));
            if let Err(why) = result {
                failures.push(self.provider.redact(&format!("{name}: {why}")));
            } else {
                fs::write(dir.join(format!("{name}.txt")), self.provider.redact(&answer.text)).map_err(|e| format!("{name}: {e}"))?;
            }
            self.log(json!({"name":name,"finish_reason":answer.reason,"usage":answer.usage}))?;
            counts.add(&Counts::from_server(&answer.usage));
        }
        Ok(())
    }
}

impl Answer {
    fn read_row(&mut self, row: &mut Value, anthropic: bool) -> Result<()> {
        let result = if anthropic { &mut row["result"] } else { row };
        if !result["error"].is_null() {
            let error = &result["error"];
            return Err(error["error"]["message"].as_str().or_else(|| error["message"].as_str()).unwrap_or("request failed").into());
        }
        if anthropic {
            if result["type"] != "succeeded" {
                return Err(result["type"].as_str().unwrap_or("request failed").into());
            }
            self.accept(result["message"].take(), true)
        } else {
            self.accept(result["response"]["body"].take(), false)
        }
    }
}

fn remote(place: &Place, record: &Record, cancel: bool) -> Result<Record> {
    let chat = record.chat.as_ref().unwrap();
    let mut api = Api::new(place, Provider::read(&chat.provider)?, false, None)?;
    let url = format!("{}/{}", api.batches(), id(&Value::String(chat.batch.as_ref().unwrap().id.clone()))?);
    let mut updated = record.clone();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|why| why.to_string())?;
    runtime
        .block_on(async {
            if cancel {
                api.send(api.client.post(format!("{url}/cancel"))).await?;
                Ok(())
            } else {
                api.results(place, &mut updated, &url).await
            }
        })
        .map_err(|why| api.provider.redact(&why))?;
    Ok(updated)
}

pub fn cancel(place: &Place, record: &Record) -> Result<()> {
    remote(place, record, true).map(drop)
}

pub fn collect(place: &Place, record: &Record) -> Result<Record> {
    // Serialize collectors, but allow stop to contact the server while wait sleeps.
    let failed = |e| format!("batch record: {e}");
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(place.file("collect")).map_err(failed)?;
    lock.lock().map_err(failed)?;
    let current = place.read()?.filter(|r| r.session == record.session).ok_or("batch replaced")?;
    if !current.pending_batch() {
        return Ok(current);
    }
    let updated = remote(place, &current, false)?;
    place.write(&updated).map_err(failed)?;
    Ok(updated)
}
