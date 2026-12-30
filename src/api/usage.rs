//! Keep counts apart from prompts. Reusing a task name replaces its log, not its usage.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Chat, config};
use crate::{
    Result, commands,
    record::{Place, Record},
};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rates {
    input: Option<f64>,
    output: Option<f64>,
    cache_write: Option<f64>,
    cache_read: Option<f64>,
    batch_input: Option<f64>,
    batch_output: Option<f64>,
    batch_cache_write: Option<f64>,
    batch_cache_read: Option<f64>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Counts {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

#[derive(Serialize, Deserialize)]
struct Ledger {
    provider: String,
    model: String,
    batch: bool,
    months: BTreeMap<String, Counts>,
}

impl Ledger {
    fn write(&self, file: &Path) -> Result<()> {
        let failed = |why| format!("usage: {why}");
        let new = file.with_extension("usage.new");
        let mut out = fs::File::create(&new).map_err(failed)?;
        out.write_all(&serde_json::to_vec(self).expect("counts are JSON")).and_then(|()| out.sync_all()).map_err(failed)?;
        drop(out);
        fs::rename(new, file).map_err(failed)
    }

    // Before usage files, the provider and model were in the record and counts in the timestamped log.
    fn retained(place: &Place, record: &Record) -> Result<Option<Self>> {
        let Some(chat) = &record.chat else { return Ok(None) };
        let Some(model) = &chat.model else { return Ok(None) };
        if chat.batch.is_some() || place.file(&format!("{}.usage", record.session)).exists() {
            return Ok(None);
        }
        let mut ledger = Self { provider: chat.provider.clone(), model: model.clone(), batch: false, months: BTreeMap::new() };
        let path = place.file("log");
        let failed = |why| format!("{}: {why}", path.display());
        let log = match fs::File::open(&path) {
            Ok(log) => log,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e)),
        };
        for line in BufReader::new(log).lines() {
            let line = line.map_err(failed)?;
            let Some((ms, data)) = line.split_once(' ') else { continue };
            let Ok(entry) = serde_json::from_str::<Value>(data) else { continue };
            if entry["usage"].is_null() {
                continue;
            }
            let Some(when) = ms.parse().ok().and_then(|ms| Timestamp::from_millisecond(ms).ok()) else { continue };
            ledger.months.entry(when.strftime("%Y-%m").to_string()).or_default().add(&Counts::from_server(&entry["usage"]));
        }
        Ok((!ledger.months.is_empty()).then_some(ledger))
    }
}

pub fn preserve(place: &Place, record: &Record) -> Result<()> {
    if let Some(ledger) = Ledger::retained(place, record)? {
        ledger.write(&place.file(&format!("{}.usage", record.session)))?;
    }
    Ok(())
}

impl Counts {
    pub fn from_server(usage: &Value) -> Self {
        let cached = usage["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or_default();
        // OpenAI includes cache hits in prompt_tokens. Claude reports all three input classes separately.
        Self {
            input: usage["input_tokens"]
                .as_u64()
                .unwrap_or_else(|| usage["prompt_tokens"].as_u64().unwrap_or_default().saturating_sub(cached)),
            output: usage["output_tokens"].as_u64().or_else(|| usage["completion_tokens"].as_u64()).unwrap_or_default(),
            cache_read: usage["cache_read_input_tokens"].as_u64().unwrap_or(cached),
            cache_write: usage["cache_creation_input_tokens"].as_u64().unwrap_or_default(),
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }

    pub fn save(&self, place: &Place, session: &str, chat: &Chat, when: Timestamp) -> Result<()> {
        let failed = |why| format!("usage: {why}");
        let file = place.file(&format!("{session}.usage"));
        let mut ledger = Ledger {
            provider: chat.provider.clone(),
            model: chat.model.clone().ok_or("missing model")?,
            batch: chat.batch.is_some(),
            months: BTreeMap::new(),
        };
        // Only one holder writes each conversation. A restarted collection replaces the entire batch.
        if !ledger.batch {
            match fs::read(&file) {
                Ok(bytes) => ledger = serde_json::from_slice(&bytes).map_err(|_| "unreadable usage file")?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(failed(e)),
            }
        }
        ledger.months.entry(when.strftime("%Y-%m").to_string()).or_default().add(self);
        ledger.write(&file)
    }

    fn cost(&self, prices: &Rates, batch: bool) -> Option<f64> {
        let rates = if batch {
            [prices.batch_input, prices.batch_output, prices.batch_cache_read, prices.batch_cache_write]
        } else {
            [prices.input, prices.output, prices.cache_read, prices.cache_write]
        };
        let mut cost = 0.0;
        for (n, rate) in [self.input, self.output, self.cache_read, self.cache_write].into_iter().zip(rates) {
            if n > 0 {
                cost += n as f64 * rate?;
            }
        }
        Some(cost / 1_000_000.0)
    }
}

pub fn show(month: &str) -> Result<()> {
    if month.len() != 7 || format!("{month}-01").parse::<jiff::civil::Date>().is_err() {
        return Err("expected YYYY-MM".into());
    }
    let prices = config::prices()?;
    let mut totals = BTreeMap::<(String, String), [Counts; 2]>::new();
    let failed = |why| format!("usage: {why}");
    for entry in fs::read_dir(Place::folder()?).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        let ledger: Ledger = match path.extension().and_then(|ext| ext.to_str()) {
            Some("usage") => {
                serde_json::from_slice(&fs::read(&path).map_err(failed)?).map_err(|_| format!("{}: invalid usage", path.display()))?
            }
            Some("json") => {
                let Some(task) = path.file_stem().and_then(|name| name.to_str()) else { continue };
                let Ok(place) = Place::of(task) else { continue };
                let Ok(Some(record)) = place.read() else { continue };
                let Some(ledger) = Ledger::retained(&place, &record)? else { continue };
                ledger
            }
            _ => continue,
        };
        if let Some(counts) = ledger.months.get(month) {
            totals.entry((ledger.provider, ledger.model)).or_default()[ledger.batch as usize].add(counts);
        }
    }
    commands::print(&format!("{month} UTC"))?;
    let mut total = 0.0;
    let mut priced = 0;
    for ((provider, model), [mut single, batch]) in totals {
        let cost = prices
            .get(&provider)
            .and_then(|table| table.get(&model))
            .and_then(|rates| Some(single.cost(rates, false)? + batch.cost(rates, true)?));
        single.add(&batch);
        let money = if let Some(cost) = cost {
            total += cost;
            priced += 1;
            format!(" ${cost:.9}")
        } else {
            String::new()
        };
        let Counts { input, output, cache_read, cache_write } = single;
        commands::print(&format!(
            "{provider} {model} input={input} output={output} cache_read={cache_read} cache_write={cache_write}{money}"
        ))?;
    }
    if priced != 0 {
        commands::print(&format!("Priced models ${total:.9}"))?;
    }
    Ok(())
}
