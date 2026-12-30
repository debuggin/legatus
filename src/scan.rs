//! Check only the configured private words and Gitleaks rules before contacting the service.
use std::path::Path;
use std::process::Stdio;
use std::{env, fs};

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::Result;

pub async fn check(path: &Path, text: &str) -> Result<()> {
    let list = fs::read_to_string(path).map_err(|why| format!("private_words {}: {why}", path.display()))?;
    let words: Vec<_> = list
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        return Err("private_words contains no words".into());
    }
    for (index, line) in text.lines().enumerate() {
        let line = line.to_lowercase();
        if words.iter().any(|word| contains_word(&line, word)) {
            return Err(format!("private word at line {}", index + 1));
        }
    }
    gitleaks(text).await
}

fn contains_word(line: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, _)| !line[..at].ends_with(part) && !line[at + word.len()..].starts_with(part))
}

async fn gitleaks(text: &str) -> Result<()> {
    let failed = |why| format!("gitleaks could not scan the message: {why}");
    let mut command = Command::new(env::var_os("GITLEAKS_BIN").unwrap_or_else(|| "gitleaks".into()));
    // Don't pick up a project's .gitleaks.toml when checking a message from it.
    command.current_dir(env::current_exe().map_err(failed)?.parent().unwrap());
    if let Some(path) = env::var_os("GITLEAKS_CONFIG") {
        command.arg("--config").arg(fs::canonicalize(path).map_err(failed)?);
    }
    let mut child = command
        .args(["stdin", "--no-banner", "--redact", "--report-format", "json", "--report-path", "-"])
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    let mut input = child.stdin.take().unwrap();
    let (written, output) = tokio::join!(async move { input.write_all(text.as_bytes()).await }, child.wait_with_output());
    written.map_err(failed)?;
    let output = output.map_err(failed)?;
    let findings: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).map_err(|_| "gitleaks returned no valid report")?;
    if let Some(hit) = findings.first() {
        let line = hit["StartLine"].as_u64().ok_or("gitleaks found a secret")?;
        let rule = hit["RuleID"].as_str().unwrap_or("secret");
        return Err(format!("gitleaks: {rule} at line {line}"));
    }
    if !output.status.success() {
        return Err("gitleaks failed".into());
    }
    Ok(())
}
