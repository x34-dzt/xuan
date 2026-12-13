//! Live drafts: translate the sentence while it is still being spoken, so English
//! appears during speech instead of after it. The final translation replaces the draft.
//!
//! One request at a time; a new one starts when the sentence has grown by at least
//! `min_new_chars` and `interval` has passed since the last one started. When the
//! sentence is committed the in-flight draft is cancelled: the final translation wins.

use super::{Priority, Router, Usage, prompt};
use crate::config::DraftConfig;
use crate::event::{Event, Events};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::{
    sync::broadcast::error::RecvError,
    task::JoinHandle,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

const TICK: Duration = Duration::from_millis(50);

pub async fn run(llm: Arc<Router>, cfg: &DraftConfig, events: Events, cancel: CancellationToken) {
    let mut rx = events.subscribe();
    let mut drafter = Drafter::new(cfg);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // Bumped on every commit; a draft task only emits while its generation is current.
    let generation = Arc::new(AtomicU64::new(0));
    let mut in_flight: Option<JoinHandle<()>> = None;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            event = rx.recv() => match event {
                Ok(Event::Partial { text }) if text.is_empty() => {
                    generation.fetch_add(1, Ordering::Relaxed);
                    if let Some(task) = in_flight.take() {
                        task.abort();
                    }
                    drafter.reset();
                    events.emit(Event::Draft { text: "".into(), first_token_ms: 0, prompt_tokens: 0, completion_tokens: 0 });
                }
                Ok(Event::Partial { text }) => drafter.update(text),
                Ok(Event::Committed { zh, .. }) => drafter.previous = Some(zh),
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            _ = tick.tick() => {}
        }

        if in_flight.as_ref().is_some_and(|t| !t.is_finished()) || !llm.can_draft() {
            continue;
        }
        if let Some(user) = drafter.next_request(Instant::now()) {
            let (llm, events, generation) = (llm.clone(), events.clone(), generation.clone());
            in_flight = Some(tokio::spawn(draft(llm, user, events, generation)));
        }
    }
    if let Some(task) = in_flight {
        task.abort();
    }
}

async fn draft(llm: Arc<Router>, user: String, events: Events, generation: Arc<AtomicU64>) {
    let mine = generation.load(Ordering::Relaxed);
    let started = Instant::now();
    let mut text = String::new();
    let mut first_token_ms = 0;
    let current = || generation.load(Ordering::Relaxed) == mine;
    let emit = |text: &str, first_token_ms: u32, usage: Usage| {
        events.emit(Event::Draft {
            text: text.into(),
            first_token_ms,
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
        });
    };
    let result = llm
        .translate(&user, Priority::Draft, |delta| {
            if text.is_empty() {
                first_token_ms = started.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
            }
            text.push_str(delta);
            if current() {
                emit(&text, first_token_ms, Usage::default());
            }
        })
        .await;
    // Drafts are best effort: a failed one is simply replaced by the next or the final.
    if let Ok(routed) = result
        && current()
    {
        emit(&text, first_token_ms, routed.usage);
    }
}

/// Decides when a new draft is worth asking for. Pure, so it's testable.
struct Drafter {
    min_new_chars: usize,
    interval: Duration,
    partial: Option<Arc<str>>,
    /// Characters of the partial when the last draft was requested.
    sent_chars: usize,
    last_request: Option<Instant>,
    /// Last committed sentence, sent as context.
    previous: Option<Arc<str>>,
}

impl Drafter {
    fn new(cfg: &DraftConfig) -> Self {
        Self {
            min_new_chars: cfg.min_new_chars,
            interval: cfg.interval,
            partial: None,
            sent_chars: 0,
            last_request: None,
            previous: None,
        }
    }

    fn update(&mut self, partial: Arc<str>) {
        self.partial = Some(partial);
    }

    fn reset(&mut self) {
        self.partial = None;
        self.sent_chars = 0;
        self.last_request = None;
    }

    fn next_request(&mut self, now: Instant) -> Option<String> {
        let partial = self.partial.as_ref()?;
        let chars = partial.chars().count();
        let grown = chars >= self.sent_chars + self.min_new_chars;
        let waited = self.last_request.is_none_or(|t| now - t >= self.interval);
        if !(grown && waited) {
            return None;
        }
        self.sent_chars = chars;
        self.last_request = Some(now);
        Some(prompt::draft_message(self.previous.as_deref(), partial))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drafter() -> Drafter {
        Drafter::new(&DraftConfig { enabled: true, min_new_chars: 4, interval: Duration::from_millis(350) })
    }

    #[test]
    fn waits_for_growth_and_interval() {
        let t0 = Instant::now();
        let mut d = drafter();
        assert!(d.next_request(t0).is_none(), "nothing spoken yet");

        d.update("今天".into());
        assert!(d.next_request(t0).is_none(), "too short");

        d.update("今天是我们".into());
        let first = d.next_request(t0).expect("grew past 4 characters");
        assert!(first.ends_with("今天是我们"));

        d.update("今天是我们最后一次".into());
        assert!(d.next_request(t0 + Duration::from_millis(100)).is_none(), "too soon");
        assert!(d.next_request(t0 + Duration::from_millis(400)).is_some());

        d.update("今天是我们最后一次一".into());
        assert!(d.next_request(t0 + Duration::from_secs(5)).is_none(), "one new character isn't worth a call");
    }

    #[test]
    fn reset_starts_the_next_sentence_fresh() {
        let t0 = Instant::now();
        let mut d = drafter();
        d.update("今天是我们最后一次".into());
        assert!(d.next_request(t0).is_some());
        d.reset();
        d.previous = Some("今天是我们最后一次。".into());
        d.update("一起逛操场".into());
        let msg = d.next_request(t0).expect("new sentence, no waiting on the old one");
        assert!(msg.contains("今天是我们最后一次。") && msg.ends_with("一起逛操场"));
    }
}
