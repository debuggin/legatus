//! Check the exact outbound text before contacting a provider. Report only categories and locations.
use std::net::IpAddr;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::{env, fs};

use regex::Regex;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::Result;

/// Some files are private by purpose even when no detector recognizes their contents.
pub fn sensitive(path: &Path) -> bool {
    let Some(name) = path.file_name() else { return true };
    let name = name.to_string_lossy().trim_end_matches([' ', '.']).to_ascii_lowercase();
    static FILES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:\.env(?:\..*)?|credentials\.json|\.npmrc|\.pypirc|\.netrc|id_(?:rsa|dsa|ed25519|ecdsa)(?:_sk)?|id_xmss|",
            r"secring\.(?:gpg|kbx)|known_hosts|authorized_keys|pii_blocklist\.txt|outbound_allowlist\.txt)$|",
            r"\.(?:pem|key|pfx|p12|pkcs12|p8|pk8|pkcs8|ppk|der|cer|crt|csr|p7b|p7c|p7s|bks|jks|keystore|truststore|",
            r"gpg|asc|age|ovpn|snk|kdbx|tfvars|tfstate(?:\.backup)?)$"
        ))
        .unwrap()
    });
    FILES.is_match(&name)
        || path.components().any(|part| {
            matches!(
                part.as_os_str().to_string_lossy().trim_end_matches([' ', '.']).to_ascii_lowercase().as_str(),
                ".ssh" | ".aws" | ".gnupg" | ".kube" | "private-keys-v1.d"
            )
        })
}

pub async fn check(path: &Path, text: &str) -> Result<()> {
    let list = fs::read_to_string(path).map_err(|why| format!("private_words {}: {why}", path.display()))?;
    let terms = list.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('#'));
    let mut private: Vec<_> = terms.map(pattern).collect::<Result<_>>()?;
    if private.is_empty() {
        return Err("private_words contains no words".into());
    }
    for name in ["USERNAME", "USER", "LOGNAME", "COMPUTERNAME", "HOSTNAME", "USERDOMAIN", "USERDNSDOMAIN"] {
        if let Ok(value) = env::var(name)
            && !value.is_empty()
        {
            private.push(pattern(&value)?);
        }
    }
    if let Some(home) = env::home_dir()
        && let Some(user) = home.file_name().and_then(|n| n.to_str())
    {
        private.push(pattern(user)?);
    }
    if let Ok(git) =
        Command::new("git").args(["config", "--global", "user.name"]).creation_flags(CREATE_NO_WINDOW).kill_on_drop(true).output().await
        && git.status.success()
    {
        let user = String::from_utf8_lossy(&git.stdout);
        if !user.trim().is_empty() {
            private.push(pattern(user.trim())?);
        }
    }

    let sensitive = Regex::new(concat!(
        r"(?i)^LEGATUS_.*_KEY$|(?:^|_)(?:(?:API|ACCESS|PRIV(?:ATE)?|TLS|SSL|SSH|SIGNING|CLIENT|CERT|ENCRYPTION|",
        r"MASTER|PGP|GPG|AGE)_?KEY|SECRET|TOKEN|PASSWORD|PASSWD|CREDENTIALS?)(?:_|$)"
    ))
    .unwrap();
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for (name, value) in env::vars_os() {
        let value = value.to_string_lossy().trim().replace("\r\n", "\n").replace('\r', "\n");
        if sensitive.is_match(&name.to_string_lossy())
            && !value.is_empty()
            && let Some(at) = normalized.find(&value)
        {
            return Err(format!("sensitive environment value at line {}", normalized[..at].split('\n').count()));
        }
    }
    let certificate = Regex::new(r"(?i)-----BEGIN [ A-Z0-9_-]*(?:PRIVATE KEY(?: BLOCK)?|PKCS(?:7|8|12)|CERTIFICATE(?: REQUEST)?)-----|PuTTY-User-Key-File-\d+:|LS0tLS1CRUdJTi|<RSAKeyValue>").unwrap();
    let email = Regex::new(r"(?i)mailto:|[a-z0-9._%+-]+@(?:[a-z0-9-]+\.)+[a-z]{2,}").unwrap();
    let author =
        Regex::new(r"(?i)^[\s+-]*(?:(?://|#|/\*+|\*)\s*)?(?:author|committer|signed-off-by|co-authored-by|reviewed-by)\s*:\s*\S").unwrap();
    let home = Regex::new(r"(?i)(?:[a-z]:[\\/]+users[\\/]+|/(?:users|home)/)[a-z0-9._-]").unwrap();
    let address = Regex::new(r#"(?i)\b(?:[a-z][a-z0-9+.-]*://|www\.)[^\s<>"']+"#).unwrap();
    for (i, line) in normalized.lines().enumerate() {
        let reason = if private.iter().any(|word| word.is_match(line)) {
            "private word"
        } else if certificate.is_match(line) {
            "key or certificate"
        } else if email.is_match(line) {
            "email"
        } else if author.is_match(line) {
            "author"
        } else if home.is_match(line) {
            "home folder"
        } else if address.find_iter(line).any(|hit| internal(hit.as_str())) {
            "private address"
        } else {
            continue;
        };
        return Err(format!("{reason} at line {}", i + 1));
    }
    gitleaks(text).await
}

fn pattern(word: &str) -> Result<Regex> {
    let literal = regex::escape(word);
    let pattern = if word.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        format!(r"(?i)(?:^|[^a-z0-9]){literal}(?:$|[^a-z0-9])")
    } else {
        format!("(?i){literal}")
    };
    Regex::new(&pattern).map_err(|_| "invalid private word".into())
}

fn internal(address: &str) -> bool {
    let mut url = address.to_owned();
    if !address.contains("://") {
        url.insert_str(0, "https://");
    }
    let Ok(url) = reqwest::Url::parse(&url) else { return true };
    if !url.username().is_empty() || url.password().is_some() {
        return true;
    }
    let Some(host) = url.host_str() else { return url.scheme() != "file" };
    let host = host.trim_end_matches('.').trim_matches(['[', ']']).to_ascii_lowercase();
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = ip.to_canonical();
        // The loopback interface reveals nothing about a private network.
        if ip.is_loopback() {
            return false;
        }
        let ranges = [
            "0.0.0.0/8",
            "10.0.0.0/8",
            "100.64.0.0/10",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.0.0.0/24",
            "192.0.2.0/24",
            "192.88.99.0/24",
            "192.168.0.0/16",
            "198.18.0.0/15",
            "198.51.100.0/24",
            "203.0.113.0/24",
            "240.0.0.0/4",
            "::/3",
            "4000::/2",
            "8000::/1",
            "2001::/23",
            "2001:db8::/32",
            "2002::/16",
            "3fff::/20",
        ];
        return ranges.iter().any(|range| range.parse::<ipnet::IpNet>().unwrap().contains(&ip));
    }
    host != "localhost"
        && (!host.contains('.')
            || ["local", "lan", "internal", "intranet", "corp", "home", "home.arpa", "localdomain", "private"]
                .iter()
                .any(|s| host == *s || host.ends_with(&format!(".{s}"))))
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
