//! Limits and warnings for the status bar: ElevenLabs credits left, and each
//! translation provider's rate limits and daily quota.

use crate::event::Event;
use crate::session::App;
use crate::translate::ProviderHealth;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

/// How often the status bar refreshes (provider state is in memory, so this is free).
const TICK: Duration = Duration::from_secs(5);
/// How often to ask ElevenLabs for the balance.
const CREDITS_EVERY: Duration = Duration::from_secs(60);
/// Measured on real sessions (~0.55 credits per second of recording); used until
/// this session has its own measurement.
const DEFAULT_CREDITS_PER_MIN: f32 = 33.0;

/// Read from ElevenLabs' `character_count` / `character_limit`, sent to the UI as `used` / `limit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Credits {
    #[serde(rename(deserialize = "character_count"))]
    pub used: u64,
    #[serde(rename(deserialize = "character_limit"))]
    pub limit: u64,
}

impl Credits {
    pub fn left(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Warning {
    pub level: Level,
    pub text: String,
}

/// Everything the status bar shows.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Health {
    pub providers: Vec<ProviderHealth>,
    pub credits: Option<Credits>,
    /// Recording time the credits left will buy.
    pub minutes_left: Option<u32>,
    pub warnings: Vec<Warning>,
}

impl Health {
    pub fn new(providers: Vec<ProviderHealth>, credits: Option<Credits>, credits_per_min: f32) -> Self {
        let minutes_left = credits.map(|c| (c.left() as f32 / credits_per_min.max(1.0)) as u32);
        let warnings = warnings(&providers, credits, minutes_left);
        Self { providers, credits, minutes_left, warnings }
    }
}

/// The rules, most serious first.
pub fn warnings(providers: &[ProviderHealth], credits: Option<Credits>, minutes_left: Option<u32>) -> Vec<Warning> {
    let mut out = Vec::new();
    let mut push = |level, text: String| out.push(Warning { level, text });

    if let (Some(c), Some(min)) = (credits, minutes_left) {
        if c.left() == 0 {
            push(Level::Error, "ElevenLabs credits are used up: recording will stop".into());
        } else if min < 10 {
            push(Level::Error, format!("ElevenLabs: {} credits left (~{min} min)", group(c.left())));
        } else if min < 60 {
            push(Level::Warn, format!("ElevenLabs: {} credits left (~{min} min)", group(c.left())));
        }
    }

    let usable = providers.iter().filter(|p| !p.disabled && p.cooldown_secs == 0).collect::<Vec<_>>();
    let fallback = usable.first().map(|p| p.name.as_str());
    let instead = |name: &str| match fallback {
        Some(other) if other != name => format!(" — using {other}"),
        _ => String::new(),
    };
    if !providers.is_empty() && providers.iter().all(|p| p.disabled) {
        push(Level::Error, "No translator available: check provider access, keys and credits".into());
    }
    for p in providers {
        if p.disabled {
            let reason = match p.disabled_status {
                Some(401) => "401 authentication",
                Some(402) => "402 payment or spending limit",
                Some(403) => "403 access forbidden",
                _ => "request rejected",
            };
            push(Level::Error, format!("{} switched off ({reason}){}", p.name, instead(&p.name)));
        } else if p.cooldown_secs > 0 {
            let wait = if p.cooldown_secs >= 600 {
                format!("for ~{} min (daily limit?)", p.cooldown_secs.div_ceil(60))
            } else {
                format!("for {}s", p.cooldown_secs)
            };
            push(Level::Warn, format!("{} rate-limited {wait}{}", p.name, instead(&p.name)));
        }
        let q = p.quota;
        if let (Some(left), Some(limit)) = (q.requests_left, q.requests_limit)
            && limit > 0
            && left * 10 < limit
        {
            push(Level::Warn, format!("{}: {} requests left today", p.name, group(left)));
        }
        if let (Some(left), Some(limit)) = (q.tokens_left, q.tokens_limit)
            && limit > 0
            && left * 10 < limit
        {
            push(Level::Warn, format!("{}: {} tokens left today", p.name, group(left)));
        }
    }
    out
}

/// 39182 → "39,182"
fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub async fn fetch_credits(app: &App) -> Result<Credits> {
    anyhow::ensure!(app.stt.engine.uses_elevenlabs(), "No ElevenLabs subscription for this engine");
    let url = format!("{}/v1/user/subscription", app.stt.api_base.trim_end_matches('/'));
    let resp = app.http.get(url).header("xi-api-key", &app.stt.api_key).send().await?.error_for_status()?;
    Ok(resp.json().await?)
}

/// Initial status before recording.
pub async fn snapshot(app: &App) -> Health {
    let credits = fetch_credits(app).await.ok();
    Health::new(app.llm.health(), credits, DEFAULT_CREDITS_PER_MIN)
}

/// Runs for a session: refreshes the status bar every few seconds, the credit
/// balance every minute, and measures this session's credit burn rate.
pub async fn monitor(app: &App, cancel: CancellationToken) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let started = Instant::now();
    let mut first: Option<Credits> = None;
    let mut credits: Option<Credits> = None;
    let mut last_fetch: Option<Instant> = None;
    let mut rate = DEFAULT_CREDITS_PER_MIN;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tick.tick() => {}
        }
        if app.stt.engine.uses_elevenlabs() && last_fetch.is_none_or(|t| t.elapsed() >= CREDITS_EVERY) {
            last_fetch = Some(Instant::now());
            if let Ok(c) = fetch_credits(app).await {
                let base = *first.get_or_insert(c);
                let minutes = started.elapsed().as_secs_f32() / 60.0;
                // The balance lags a little; only trust a measurement over a couple of minutes.
                if minutes >= 2.0 && c.used > base.used {
                    rate = (c.used - base.used) as f32 / minutes;
                }
                credits = Some(c);
            }
        }
        app.events.emit(Event::Health(Health::new(app.llm.health(), credits, rate)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::DailyQuota;

    fn provider(name: &str) -> ProviderHealth {
        ProviderHealth { name: name.into(), cooldown_secs: 0, disabled: false, disabled_status: None, quota: DailyQuota::default() }
    }

    fn texts(w: &[Warning]) -> Vec<(Level, &str)> {
        w.iter().map(|w| (w.level, w.text.as_str())).collect()
    }

    #[test]
    fn healthy_means_no_warnings() {
        let h = Health::new(vec![provider("cerebras"), provider("groq")], Some(Credits { used: 0, limit: 39_182 }), 33.0);
        assert!(h.warnings.is_empty());
        assert_eq!(h.minutes_left, Some(1187));
    }

    #[test]
    fn credits_warn_under_an_hour_and_alarm_under_ten_minutes() {
        let warn = Health::new(vec![], Some(Credits { used: 38_000, limit: 39_182 }), 33.0);
        assert_eq!(texts(&warn.warnings), [(Level::Warn, "ElevenLabs: 1,182 credits left (~35 min)")]);
        let alarm = Health::new(vec![], Some(Credits { used: 39_000, limit: 39_182 }), 33.0);
        assert_eq!(alarm.warnings[0].level, Level::Error);
        let empty = Health::new(vec![], Some(Credits { used: 39_182, limit: 39_182 }), 33.0);
        assert!(empty.warnings[0].text.contains("used up"));
    }

    #[test]
    fn rate_limits_and_outages_name_the_fallback() {
        let limited = ProviderHealth { cooldown_secs: 40, ..provider("cerebras") };
        let w = warnings(&[limited, provider("groq")], None, None);
        assert_eq!(texts(&w), [(Level::Warn, "cerebras rate-limited for 40s — using groq")]);

        let daily = ProviderHealth { cooldown_secs: 3 * 3600, ..provider("groq") };
        assert!(warnings(&[provider("cerebras"), daily], None, None)[0].text.contains("daily limit"));

        let off = ProviderHealth { disabled: true, disabled_status: Some(403), ..provider("cerebras") };
        let w = warnings(&[off, provider("groq")], None, None);
        assert_eq!(texts(&w), [(Level::Error, "cerebras switched off (403 access forbidden) — using groq")]);
    }

    #[test]
    fn everything_down_is_an_error() {
        let off = |n| ProviderHealth { disabled: true, ..provider(n) };
        let w = warnings(&[off("cerebras"), off("groq")], None, None);
        assert_eq!(w[0].text, "No translator available: check provider access, keys and credits");
    }

    #[test]
    fn low_daily_quota_warns() {
        let quota = DailyQuota { requests_left: Some(80), requests_limit: Some(1000), ..DailyQuota::default() };
        let w = warnings(&[ProviderHealth { quota, ..provider("groq") }], None, None);
        assert_eq!(texts(&w), [(Level::Warn, "groq: 80 requests left today")]);
    }

    #[test]
    fn credits_read_elevenlabs_names_and_send_plain_ones() {
        let c: Credits = serde_json::from_str(r#"{"tier":"starter","character_count":3079,"character_limit":39182}"#).unwrap();
        assert_eq!(c, Credits { used: 3079, limit: 39_182 });
        let sent = serde_json::to_value(c).unwrap();
        assert_eq!(sent, serde_json::json!({"used": 3079, "limit": 39182}));
    }

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(group(0), "0");
        assert_eq!(group(999), "999");
        assert_eq!(group(39_182), "39,182");
        assert_eq!(group(216_000_000), "216,000,000");
    }
}
