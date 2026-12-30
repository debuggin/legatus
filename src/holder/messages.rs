//! Only the holder writes. A visitor takes a copy without waiting for the next event from the agent.

use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use crate::record::Recent;

#[derive(Clone)]
pub(crate) struct Live(Arc<Mutex<State>>);

struct State {
    messages: Recent,
    // Antigravity sometimes sends a separate message consisting entirely of blank lines.
    // Keep leading whitespace in case words follow, without displacing a message for it.
    leading: Option<String>,
    // Never serialized. As in wait, redact the assembled text, since a key can span deltas.
    key: Option<String>,
}

impl Live {
    pub(super) fn new(previous: Option<Recent>) -> Self {
        let messages = previous.unwrap_or_else(|| Recent { older: String::new(), latest: String::new(), since: SystemTime::now() });
        Self(Arc::new(Mutex::new(State { messages, leading: None, key: None })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn redact(&self, key: &str) {
        self.state().key = Some(key.into());
    }

    pub(crate) fn turn(&self) {
        self.state().messages.since = SystemTime::now();
    }

    pub(crate) fn push(&self, first: bool, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut state = self.state();
        if first {
            state.leading = Some(String::new());
        }
        if let Some(leading) = &mut state.leading
            && text.trim().is_empty()
        {
            leading.push_str(text);
            return;
        }
        if let Some(prefix) = state.leading.take() {
            let messages = &mut state.messages;
            messages.older = mem::take(&mut messages.latest);
            messages.latest = prefix;
        }
        let messages = &mut state.messages;
        messages.latest.push_str(text);
        messages.since = SystemTime::now();
    }

    /// Codex supplies the authoritative text again at completion. A repeat doesn't break the silence.
    pub(super) fn complete(&self, text: &str) {
        let mut state = self.state();
        if state.leading.take().is_some() {
            let messages = &mut state.messages;
            messages.older = mem::take(&mut messages.latest);
        }
        let messages = &mut state.messages;
        if messages.latest != text {
            text.clone_into(&mut messages.latest);
            messages.since = SystemTime::now();
        }
    }

    pub(crate) fn snapshot(&self) -> Recent {
        let state = self.state();
        let mut messages = state.messages.clone();
        if let Some(key) = &state.key {
            messages.older = messages.older.replace(key, "[redacted]");
            messages.latest = messages.latest.replace(key, "[redacted]");
        }
        messages
    }
}
