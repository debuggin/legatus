//! Use the SDK's message types on the same transport as chat completions.
use anthropic::types::messages::{
    CacheControl, ContentBlockParam, EffortLevel, MessageCreateParams, MessageParam, OutputConfig, TextBlockParam,
};
use serde_json::Value;

use super::{Answer, Message, models::Model};
use crate::Result;

pub(super) fn params(model: &Model, messages: &[&Message], effort: Option<&str>) -> Result<Value> {
    let maximum =
        model.maximum().and_then(|n| i64::try_from(n).ok()).ok_or("the server did not give a usable max_tokens for this model")?;
    // A cache hit needs an identical prefix. Mark the latest attachment, before the changing question.
    let last = messages.iter().rposition(|m| m.files.as_ref().is_some_and(|f| !f.is_empty()));
    let turns = messages.iter().enumerate().map(|(index, m)| {
        if m.role == "assistant" {
            return MessageParam::assistant(m.content.as_str());
        }
        let Some(files) = m.files.as_ref().filter(|f| !f.is_empty()) else {
            return MessageParam::user(m.content.as_str());
        };
        let mut prefix = TextBlockParam::new(files.as_str());
        if last == Some(index) {
            prefix = prefix.cache_control(CacheControl::ephemeral());
        }
        let mut blocks = vec![ContentBlockParam::from(prefix)];
        if !m.content.is_empty() {
            blocks.push(TextBlockParam::new(m.content.as_str()).into());
        }
        MessageParam::user(blocks)
    });
    let mut params = MessageCreateParams::new(model.id.as_str(), turns, maximum);
    if let Some(level) = effort {
        params = params.output_config(OutputConfig::new().effort(EffortLevel::from_raw(level)));
    }
    serde_json::to_value(params).map_err(|why| why.to_string())
}

impl Answer {
    pub(super) fn claude(&mut self, part: Value) -> Result<()> {
        let message = if part["type"] == "message_start" { &part["message"] } else { &part };
        // Usage in a message_delta is cumulative. The last event may report only output.
        if let Some(counts) = message["usage"].as_object() {
            for (name, count) in counts {
                self.usage[name] = count.clone();
            }
        }
        if let Some(reason) = message["stop_reason"].as_str().or_else(|| part["delta"]["stop_reason"].as_str()) {
            self.reason = Some(reason.into());
        }
        if let Some(blocks) = message["content"].as_array() {
            for block in blocks {
                self.block(block);
            }
        }
        self.block(&part["content_block"]);
        self.block(&part["delta"]);
        Ok(())
    }

    fn block(&mut self, block: &Value) {
        if matches!(block["type"].as_str(), Some("text" | "text_delta"))
            && let Some(words) = block["text"].as_str()
        {
            self.text.push_str(words);
        }
    }
}
