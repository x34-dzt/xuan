//! Opt-in delivery of completed translated sentences to one Discord channel:
//! the server channel in DISCORD_CHANNEL_ID when it is set, otherwise the recipient's bot DM.

use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, time::Duration};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use xuan::event::Event;

const API: &str = "https://discord.com/api/v10";
const MAX_PENDING: usize = 128;
const MAX_MESSAGE_UNITS: usize = 2000;

/// Where translations go.
enum Target<'a> {
    /// A server channel, such as a voice channel's chat.
    Channel(&'a str),
    /// A direct message to this user.
    Dm(&'a str),
}

/// Server channel types whose chat a bot can post in: text, voice, announcement and stage.
const POSTABLE_CHANNELS: [u64; 4] = [0, 2, 5, 13];

pub struct Discord {
    client: Client,
    token: String,
    base: String,
    channel: String,
    place: String,
}

fn snowflake(value: &str) -> bool {
    value.parse::<u64>().is_ok_and(|n| n > 0) && value.bytes().all(|b| b.is_ascii_digit())
}

impl Discord {
    pub async fn connect() -> Result<Self> {
        let token = env::var("DISCORD_BOT_TOKEN").context("DISCORD_BOT_TOKEN is missing from .env")?;
        ensure!(!token.trim().is_empty(), "DISCORD_BOT_TOKEN is empty");
        let channel = env::var("DISCORD_CHANNEL_ID").unwrap_or_default();
        if !channel.trim().is_empty() {
            ensure!(snowflake(&channel), "DISCORD_CHANNEL_ID must be a numeric channel ID");
            return Self::open(API, token, Target::Channel(&channel)).await;
        }
        let recipient = env::var("DISCORD_RECIPIENT_ID")
            .context("Set DISCORD_CHANNEL_ID for a server channel or DISCORD_RECIPIENT_ID for a DM in .env")?;
        ensure!(snowflake(&recipient), "DISCORD_RECIPIENT_ID must be a numeric user ID");
        Self::open(API, token, Target::Dm(&recipient)).await
    }

    /// Where messages go, for the startup line.
    pub fn describe(&self) -> &str {
        &self.place
    }

    async fn open(base: &str, token: String, target: Target<'_>) -> Result<Self> {
        let client = Client::builder()
            .user_agent("DiscordBot (https://xuan.dhruvparmar.me, 0.1.0)")
            .timeout(Duration::from_secs(15))
            .build()?;
        let auth = format!("Bot {token}");
        let identity = client.get(format!("{base}/users/@me"))
            .header("Authorization", &auth).send().await.context("Discord authentication connection failed")?;
        let identity = checked_json(identity).await?;
        ensure!(identity["bot"].as_bool() == Some(true), "Discord credential is not a bot token");
        let (channel_id, place) = match target {
            Target::Channel(id) => {
                let channel = client.get(format!("{base}/channels/{id}"))
                    .header("Authorization", &auth).send().await.context("Discord channel lookup failed")?;
                let channel = checked_json(channel).await?;
                ensure!(channel["type"].as_u64().is_some_and(|kind| POSTABLE_CHANNELS.contains(&kind)),
                    "DISCORD_CHANNEL_ID is not a server text, voice or announcement channel");
                let name = channel["name"].as_str().unwrap_or("channel");
                (id.to_string(), format!("#{name}"))
            }
            Target::Dm(recipient) => {
                let channel = client.post(format!("{base}/users/@me/channels"))
                    .header("Authorization", &auth)
                    .json(&json!({"recipient_id": recipient}))
                    .send().await.context("Discord DM connection failed")?;
                let channel = checked_json(channel).await?;
                let channel_id = channel["id"].as_str().filter(|id| snowflake(id))
                    .context("Discord returned an invalid channel ID")?;
                ensure!(channel["type"].as_u64() == Some(1), "Discord did not return a DM channel");
                ensure!(channel["recipients"].as_array().is_some_and(|users|
                    users.iter().any(|user| user["id"].as_str() == Some(recipient))),
                    "Discord DM recipient did not match configuration");
                (channel_id.to_string(), "the recipient's DM".to_string())
            }
        };
        Ok(Self { client, token, base: base.into(), channel: channel_id, place })
    }

    async fn send(&self, text: &str) -> Result<()> {
        let url = format!("{}/channels/{}/messages", self.base, self.channel);
        for part in split_message(text) {
            for attempt in 0..=2 {
                let response = self.client.post(&url)
                    .header("Authorization", format!("Bot {}", self.token))
                    .json(&json!({"content": part, "allowed_mentions": {"parse": []}}))
                    .send().await.context("Discord send connection failed; delivery uncertain")?;
                if response.status().is_success() {
                    break;
                }
                let status = response.status();
                let body: Value = response.json().await.unwrap_or_default();
                if status == StatusCode::TOO_MANY_REQUESTS && attempt < 2 {
                    let wait = body["retry_after"].as_f64().unwrap_or(1.0);
                    if wait.is_finite() && (0.0..=15.0).contains(&wait) {
                        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                        continue;
                    }
                }
                return Err(discord_error(status, &body));
            }
        }
        Ok(())
    }

    /// Events arrive out of order when translations run concurrently. Only
    /// completed, successful translations enter the ordered delivery queue.
    pub async fn forward(&self, mut events: broadcast::Receiver<Event>, cancel: CancellationToken) -> Result<()> {
        let mut pending = BTreeMap::new();
        let mut next = 0;
        loop {
            let event = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(()),
                result = events.recv() => result.context("Discord translation event queue fell behind or closed")?,
            };
            match event {
                Event::Translated { id, en, provider, .. } if id >= next => {
                    let text = if provider.is_empty() || en.trim().is_empty() { None } else { Some(en) };
                    pending.entry(id).or_insert(text);
                    ensure!(pending.len() <= MAX_PENDING, "Discord translation queue is full; restart recording");
                    while let Some(text) = pending.remove(&next) {
                        next += 1;
                        if let Some(text) = text {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return Ok(()),
                                result = self.send(&text) => result?,
                            }
                            eprintln!("[xuan] Delivered Chinese translation to {}", self.place);
                        }
                    }
                }
                Event::Status { running: false, .. } => return Ok(()),
                _ => {}
            }
        }
    }
}

fn split_message(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        if units + ch.len_utf16() > MAX_MESSAGE_UNITS {
            parts.push(&text[start..index]);
            start = index;
            units = 0;
        }
        units += ch.len_utf16();
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

async fn checked_json(response: reqwest::Response) -> Result<Value> {
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        return Err(discord_error(status, &body));
    }
    Ok(body)
}

fn discord_error(status: StatusCode, body: &Value) -> anyhow::Error {
    let code = body["code"].as_u64().unwrap_or(0);
    let detail = match (status.as_u16(), code) {
        (_, 50007) => "Recipient cannot receive bot DMs; check Discord privacy settings and mutual server membership",
        (401, _) => "Bot authentication failed",
        (403, 50001) => "Bot cannot see this channel; give XUAN_BOT View Channel there",
        (403, 50013) => "Bot lacks permission to post here; give XUAN_BOT Send Messages in this channel",
        (403, _) => "Bot access forbidden",
        (429, _) => "Discord rate limit; stop and retry after the limit clears",
        _ => "Discord request failed",
    };
    anyhow::anyhow!("Discord HTTP {} (code {}): {}", status.as_u16(), code, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, http::HeaderMap, routing::{get, post}};
    use std::sync::{Arc, Mutex};
    use xuan::event::Events;

    fn translated(id: u64, text: &str, success: bool) -> Event {
        Event::Translated {
            id, en: text.into(), first_token_ms: 0, total_ms: 0,
            prompt_tokens: 0, completion_tokens: 0,
            provider: if success { "test".into() } else { "".into() },
        }
    }

    #[tokio::test]
    async fn bot_dm_sends_final_translations_in_order_and_respects_rate_limit() {
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/users/@me", get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bot mock-token");
                Json(json!({"bot":true}))
            }))
            .route("/users/@me/channels", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bot mock-token");
                assert_eq!(body["recipient_id"], "123");
                Json(json!({"id":"456","type":1,"recipients":[{"id":"123"}]}))
            }))
            .route("/channels/456/messages", post({
                let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
                move |State(received): State<Arc<Mutex<Vec<String>>>>, headers: HeaderMap, Json(body): Json<Value>| {
                    let attempts = attempts.clone();
                    async move {
                        assert_eq!(headers["authorization"], "Bot mock-token");
                        assert_eq!(body["allowed_mentions"]["parse"], json!([]));
                        if attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                            return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"retry_after":0})));
                        }
                        received.lock().unwrap().push(body["content"].as_str().unwrap().into());
                        (StatusCode::OK, Json(json!({"id":"789"})))
                    }
                }
            })).with_state(received.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let bot = Discord::open(&base, "mock-token".into(), Target::Dm("123")).await.unwrap();
        let events = Events::new();
        let rx = events.subscribe();
        events.emit(translated(2, "再见", true));
        events.emit(Event::Partial { text: "unfinished".into() });
        events.emit(translated(1, "failed", false));
        events.emit(translated(0, "你好", true));
        events.emit(translated(0, "duplicate", true));
        events.status(false, "stopped");
        bot.forward(rx, CancellationToken::new()).await.unwrap();
        assert_eq!(*received.lock().unwrap(), ["你好", "再见"]);
    }

    #[tokio::test]
    async fn server_channel_target_posts_to_that_channel() {
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/users/@me", get(|| async { Json(json!({"bot":true})) }))
            .route("/channels/777", get(|| async { Json(json!({"id":"777","type":2,"name":"room"})) }))
            .route("/channels/777/messages", post(
                |State(received): State<Arc<Mutex<Vec<String>>>>, Json(body): Json<Value>| async move {
                    received.lock().unwrap().push(body["content"].as_str().unwrap().into());
                    Json(json!({"id":"1"}))
                }))
            .with_state(received.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let bot = Discord::open(&base, "mock-token".into(), Target::Channel("777")).await.unwrap();
        assert_eq!(bot.describe(), "#room");
        let events = Events::new();
        let rx = events.subscribe();
        events.emit(translated(0, "你好", true));
        events.status(false, "stopped");
        bot.forward(rx, CancellationToken::new()).await.unwrap();
        assert_eq!(*received.lock().unwrap(), ["你好"]);
    }

    #[test]
    fn unicode_message_split_preserves_text_and_limits() {
        let long = "你😀".repeat(1500);
        let parts = split_message(&long);
        assert_eq!(parts.concat(), long);
        assert!(parts.iter().all(|s| s.encode_utf16().count() <= MAX_MESSAGE_UNITS));
        assert!(split_message("").is_empty());
    }

    #[test]
    fn denied_dm_error_does_not_echo_body() {
        let error = discord_error(StatusCode::FORBIDDEN, &json!({"code":50007,"message":"private-data"}));
        assert!(error.to_string().contains("50007"));
        assert!(!error.to_string().contains("private-data"));
    }
}
