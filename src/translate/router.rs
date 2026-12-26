//! Chooses a provider for every request, so one provider's limits never stop the app.
//!
//! Finals try the providers in order (primary first), skipping any that are rate-limited
//! or switched off. Every provider but the last gets one quick attempt, so a rate limit
//! moves the line to the next provider at once instead of waiting it out; the last one
//! retries. Failover only happens before any text has streamed, so words are never
//! duplicated. If every provider is down the line fails with an error and the next line
//! tries again: the session itself never stops over translation.
//!
//! Drafts use one provider (by default the last, so they don't spend the primary's
//! budget), one attempt, and are skipped while it is unavailable.

use super::{Llm, ProviderHealth, Usage, prompt::Prompts};
use crate::config::LlmConfig;
use anyhow::{Result, anyhow};
use std::sync::Arc;

/// Retries on the last provider standing for a final translation.
const LAST_RESORT_ATTEMPTS: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// What the user reads: full prompt, failover, retries.
    Final,
    /// A disposable preview: short prompt, one attempt, best effort.
    Draft,
}

/// A finished request: tokens billed and which provider answered.
#[derive(Clone, Debug)]
pub struct Routed {
    pub usage: Usage,
    pub provider: Arc<str>,
}

pub struct Router {
    providers: Vec<(Arc<str>, Llm)>,
    draft: usize,
    prompts: Prompts,
}

impl Router {
    /// `providers` in order of preference for finals. `draft_provider` names the one
    /// drafts use; `None` means the last one.
    pub fn new(providers: Vec<LlmConfig>, draft_provider: Option<&str>, prompts: Prompts) -> Result<Self> {
        if providers.is_empty() {
            return Err(anyhow!("no translation provider configured"));
        }
        let providers = providers
            .into_iter()
            .map(|cfg| Ok((Arc::<str>::from(cfg.provider.as_str()), Llm::new(cfg)?)))
            .collect::<Result<Vec<_>>>()?;
        let draft = match draft_provider {
            Some(name) => providers
                .iter()
                .position(|(n, _)| &**n == name)
                .ok_or_else(|| anyhow!("DRAFT_PROVIDER {name} is not one of the translation providers"))?,
            None => providers.len() - 1,
        };
        Ok(Self { providers, draft, prompts })
    }

    /// Opens every provider's connection ahead of time.
    pub async fn warm_up(&self) {
        futures_util::future::join_all(self.providers.iter().map(|(_, llm)| llm.warm_up())).await;
    }

    /// OpenRouter serves speech and chat on the same origin. A clone shares the warm pool.
    pub(crate) fn primary_client(&self) -> reqwest::Client {
        self.providers[0].1.http.clone()
    }

    /// Every provider's state, in order of preference.
    pub fn health(&self) -> Vec<ProviderHealth> {
        self.providers.iter().map(|(_, llm)| llm.health()).collect()
    }

    pub fn reset_session(&self) {
        for (_, llm) in &self.providers {
            llm.reset_session();
        }
    }

    fn draft_index(&self) -> Option<usize> {
        let (name, primary) = &self.providers[self.draft];
        if primary.available() {
            Some(self.draft)
        } else if name.starts_with("openrouter") {
            self.providers.iter().position(|(_, llm)| llm.available())
        } else {
            None
        }
    }

    /// Whether a draft would be sent right now.
    pub fn can_draft(&self) -> bool {
        self.draft_index().is_some()
    }

    pub async fn translate(&self, user: &str, priority: Priority, mut on_delta: impl FnMut(&str)) -> Result<Routed> {
        if priority == Priority::Draft {
            let index = self.draft_index().ok_or_else(|| anyhow!("draft provider unavailable"))?;
            let (name, llm) = &self.providers[index];
            let usage = llm.complete(self.prompts.draft, user, 1, on_delta).await?;
            return Ok(Routed { usage, provider: name.clone() });
        }

        let healthy: Vec<_> = self.providers.iter().filter(|(_, llm)| llm.available()).collect();
        // Everyone is cooling down: try them all anyway, a cooldown may be over by now.
        let order = if healthy.is_empty() { self.providers.iter().filter(|(_, llm)| !llm.health().disabled).collect() } else { healthy };
        if order.is_empty() { return Err(anyhow!("All translation routes refused access. Stop and restart recording to retry.")); }
        let mut errors = Vec::with_capacity(order.len());
        for (i, (name, llm)) in order.iter().enumerate() {
            let attempts = if i + 1 == order.len() { LAST_RESORT_ATTEMPTS } else { 1 };
            let mut streamed = false;
            let result = llm
                .complete(self.prompts.system, user, attempts, |delta| {
                    streamed = true;
                    on_delta(delta);
                })
                .await;
            match result {
                Ok(usage) => return Ok(Routed { usage, provider: name.clone() }),
                // Text is already on screen: switching now would duplicate it.
                Err(e) if streamed => return Err(e.context(format!("{name} failed mid-answer"))),
                Err(e) => errors.push(format!("{name}: {e:#}")),
            }
        }
        Err(anyhow!("every provider failed: {}", errors.join(" | ")))
    }
}
