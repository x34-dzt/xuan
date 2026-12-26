use crate::health::Health;
use serde::Serialize;
use std::sync::Arc;
use tokio::sync::broadcast;

/// Everything the pipeline reports. Strings are `Arc<str>` so fan-out to the
/// terminal and every browser tab is a refcount bump, not a copy.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Engine { selected: crate::config::Engine, switchable: bool, available: Vec<crate::config::Engine> },
    Status { running: bool, detail: Arc<str> },
    /// Live, still-changing transcript of the current sentence. Empty clears it.
    Partial { text: Arc<str> },
    Committed { id: u64, zh: Arc<str> },
    Speaker { id: u64, speaker: Arc<str> },
    Delta { id: u64, text: Arc<str> },
    Translated {
        id: u64,
        en: Arc<str>,
        first_token_ms: u32,
        total_ms: u32,
        prompt_tokens: u32,
        completion_tokens: u32,
        /// Which translation provider answered (empty if all failed).
        provider: Arc<str>,
    },
    /// Provisional English for the sentence still being spoken. Replaces the previous
    /// draft; empty clears it.
    Draft { text: Arc<str>, first_token_ms: u32, prompt_tokens: u32, completion_tokens: u32 },
    Error { message: Arc<str> },
    /// Credits left, provider status and warnings, for the status bar.
    Health(Health),
}

#[derive(Clone)]
pub struct Events(broadcast::Sender<Event>);

impl Default for Events {
    fn default() -> Self {
        Self(broadcast::channel(1024).0)
    }
}

impl Events {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn emit(&self, event: Event) {
        // No subscribers is fine: nobody is watching yet.
        let _ = self.0.send(event);
    }

    pub fn status(&self, running: bool, detail: impl Into<Arc<str>>) {
        self.emit(Event::Status { running, detail: detail.into() });
    }

    pub fn error(&self, message: impl Into<Arc<str>>) {
        self.emit(Event::Error { message: message.into() });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.0.subscribe()
    }
}
