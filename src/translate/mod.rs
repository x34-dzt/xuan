//! Translation: every committed sentence is translated in its own task, so a slow
//! reply never holds up the next one. See `context` for what goes along with each sentence.

mod context;
pub mod draft;
mod llm;
pub mod prompt;
mod router;

pub use llm::{DailyQuota, Llm, ProviderHealth, Usage};
pub use prompt::Prompts;
pub use router::{Priority, Routed, Router};

use crate::config::ContextConfig;
use crate::event::{Event, Events};
use crate::stt::Segment;
use context::Context;
use std::sync::Arc;
use tokio::{sync::mpsc, task::JoinSet};

/// Runs until the segment channel closes, then waits for in-flight translations.
pub async fn run(
    llm: Arc<Router>,
    context: &ContextConfig,
    mut segments: mpsc::UnboundedReceiver<Segment>,
    events: Events,
) {
    let mut context = Context::new(context);
    let mut tasks = JoinSet::new();

    while let Some(segment) = segments.recv().await {
        let user = context.prompt_for(&segment);
        tasks.spawn(translate(llm.clone(), segment, user, events.clone()));
        while tasks.try_join_next().is_some() {}
    }
    while tasks.join_next().await.is_some() {}
}

async fn translate(llm: Arc<Router>, segment: Segment, user: String, events: Events) {
    let Segment { id, committed_at, .. } = segment;
    let mut en = String::new();
    let mut first_token = None;
    let routed = llm
        .translate(&user, Priority::Final, |delta| {
            first_token.get_or_insert_with(|| committed_at.elapsed());
            en.push_str(delta);
            events.emit(Event::Delta { id, text: delta.into() });
        })
        .await
        .map_err(|e| events.error(format!("translation failed: {e:#}")))
        .ok();
    let (usage, provider) = routed.map_or((Usage::default(), Arc::from("")), |r| (r.usage, r.provider));
    let ms = |d: std::time::Duration| d.as_millis().try_into().unwrap_or(u32::MAX);
    // Always emitted, even on failure, so ordered consumers never wait on a missing line.
    events.emit(Event::Translated {
        id,
        en: en.trim().into(),
        first_token_ms: first_token.map_or(0, ms),
        total_ms: ms(committed_at.elapsed()),
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        provider,
    });
}
