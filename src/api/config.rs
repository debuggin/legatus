//! Configuration and credentials stay local. No part of Provider is serializable.
use std::collections::HashMap;
use std::path::PathBuf;
use std::{env, fs};

use serde::Deserialize;
use toml::Spanned;

use super::usage::Rates;
use crate::{Result, record};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    private_words: Vec<String>,
    #[serde(default)]
    providers: HashMap<String, Settings>,
    #[serde(default)]
    agents: HashMap<String, Agent>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agent {
    client_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    kind: Option<Spanned<String>>,
    url: Option<Spanned<String>>,
    key: Option<Key>,
    scan: Option<bool>,
    model: Option<String>,
    effort: Option<String>,
    #[serde(default)]
    prices: HashMap<String, Rates>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    env: String,
}

pub(super) struct Provider {
    pub anthropic: bool,
    pub effort: Option<String>,
    pub home: PathBuf,
    pub url: String,
    pub key: String,
    pub model: Option<String>,
    pub private_words: Option<Vec<String>>,
}

impl Config {
    fn read() -> Result<(PathBuf, String, Self)> {
        let home = match env::var_os("LEGATUS_HOME") {
            Some(folder) => PathBuf::from(folder),
            None => record::home()?,
        };
        Self::at(home)
    }

    fn at(home: PathBuf) -> Result<(PathBuf, String, Self)> {
        let file = home.join("config.toml");
        let text = fs::read_to_string(&file).map_err(|why| format!("{}: {why}", file.display()))?;
        let line = |at: usize| text.as_bytes()[..at].iter().filter(|&&b| b == b'\n').count() + 1;
        let config: Config = toml::from_str(&text).map_err(|error| {
            // TOML diagnostics can include the entire line, even an accidentally pasted key.
            let number = line(error.span().map_or(0, |span| span.start));
            let reason = if error.message().starts_with("unknown field") {
                "unknown setting"
            } else if error.message().contains("struct Key") {
                "key must be { env = \"NAME\" }"
            } else {
                "invalid setting or syntax"
            };
            format!("{} line {number}: {reason}", file.display())
        })?;
        Ok((home, text, config))
    }
}

/// Dispatchers can keep the records in a separate LEGATUS_HOME and still select a user profile.
pub(crate) fn client_name(profile: &str) -> Result<String> {
    let home = match env::var_os("LEGATUS_HOME").map(PathBuf::from) {
        Some(folder) if folder.join("config.toml").exists() => folder,
        _ => record::home()?,
    };
    let (home, _, mut config) = Config::at(home)?;
    let agent =
        config.agents.remove(profile).ok_or_else(|| format!("{}: unknown agent profile {profile}", home.join("config.toml").display()))?;
    let variable = format!("LEGATUS_{}_CLIENT_NAME", profile.to_ascii_uppercase());
    let name = env::var(&variable).unwrap_or(agent.client_name);
    if name.trim().is_empty() {
        return Err(format!("empty client name for {profile}"));
    }
    Ok(name)
}

pub(super) fn prices() -> Result<HashMap<String, HashMap<String, Rates>>> {
    let (_, _, config) = Config::read()?;
    let mut prices = HashMap::new();
    for (name, settings) in config.providers {
        let variable = format!("LEGATUS_{}_PRICES", name.to_ascii_uppercase());
        let rates = match env::var(&variable) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| format!("invalid {variable}"))?,
            Err(env::VarError::NotPresent) => settings.prices,
            Err(_) => return Err(format!("invalid {variable}")),
        };
        prices.insert(name, rates);
    }
    Ok(prices)
}

impl Provider {
    pub fn read(name: &str) -> Result<Self> {
        let (home, text, mut config) = Config::read()?;
        let file = home.join("config.toml");
        let settings = config.providers.remove(name).ok_or_else(|| format!("{}: unknown provider", file.display()))?;
        let line = |at: usize| text.as_bytes()[..at].iter().filter(|&&b| b == b'\n').count() + 1;
        let variable = |field: &str| format!("LEGATUS_{}_{field}", name.to_ascii_uppercase());
        let over = |field: &str| match env::var(variable(field)) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(format!("invalid {field} variable")),
        };
        let required = |field: &str, value: Option<Spanned<String>>, valid: fn(&str) -> bool| {
            if let Some(value) = over(field)? {
                return valid(&value).then_some(value).ok_or_else(|| format!("invalid {field} variable"));
            }
            let value = value.ok_or_else(|| format!("config.toml: missing {field}"))?;
            if !valid(value.get_ref()) {
                return Err(format!("config.toml line {}: invalid {field}", line(value.span().start)));
            }
            Ok(value.into_inner())
        };
        let anthropic = required("KIND", settings.kind, |kind| matches!(kind, "openai" | "anthropic"))? == "anthropic";
        let url = required("URL", settings.url, |url| {
            reqwest::Url::parse(url).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.host().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
            })
        })?;
        let key = over("KEY")?
            .or_else(|| settings.key.and_then(|key| env::var(key.env).ok()))
            .filter(|key| !key.trim().is_empty())
            .ok_or("the provider's key environment variable is missing or empty")?;
        let scan = over("SCAN")?
            .map(|value| value.parse::<bool>().map_err(|_| "SCAN must be true or false"))
            .transpose()?
            .or(settings.scan)
            .ok_or("config.toml: set scan to true or false")?;
        let private_words = if scan {
            let words = match env::var("LEGATUS_PRIVATE_WORDS") {
                Ok(value) => serde_json::from_str(&value).map_err(|_| "LEGATUS_PRIVATE_WORDS must be an array of strings")?,
                Err(env::VarError::NotPresent) => config.private_words,
                Err(_) => return Err("invalid LEGATUS_PRIVATE_WORDS".into()),
            };
            let words: Vec<_> = words.iter().map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).collect();
            if words.is_empty() {
                return Err("scanning needs private_words at the top of config.toml".into());
            }
            Some(words)
        } else {
            None
        };
        Ok(Self {
            home,
            url: url.trim_end_matches('/').to_owned(),
            key,
            private_words,
            model: over("MODEL")?.or(settings.model),
            anthropic,
            effort: over("EFFORT")?.or(settings.effort),
        })
    }

    pub fn redact(&self, text: &str) -> String {
        text.replace(&self.key, "[redacted]")
    }
}
